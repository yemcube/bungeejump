//! Windows backend: UI Automation (cached snapshots, patterns) + SendInput.
//! M2 scope: single COM apartment on the calling thread; Invoke runs on a short-lived worker with a
//! 300 ms budget because some apps block inside Invoke while a modal dialog is open (review C6).

use crate::*;
use anyhow::{anyhow, bail, Context, Result};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use uiautomation::patterns::{
    UIExpandCollapsePattern, UIInvokePattern, UILegacyIAccessiblePattern, UIScrollItemPattern,
    UIScrollPattern, UISelectionItemPattern, UITogglePattern, UIValuePattern,
};
use uiautomation::types::{ControlType, Handle, ScrollAmount, ToggleState, TreeScope, UIProperty};
use uiautomation::{UIAutomation, UIElement};
use windows::core::BOOL;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Console::GetConsoleWindow;
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct WinPlatform {
    auto: UIAutomation,
    /// Live elements: last snapshot first, then elements resolved by queries.
    table: Vec<UIElement>,
    own_pids: Vec<u32>,
    last_own_esc: Option<Instant>,
}

struct SendEl(UIElement);
// SAFETY: UIA client objects created in the MTA may be used from any MTA thread; the worker
// thread joins the MTA before touching the element.
unsafe impl Send for SendEl {}

impl WinPlatform {
    /// A visible point inside `h` whose element is inert (pane, text, group…: no invoke, toggle,
    /// value or selection behaviour), for an activation click when the caption is covered.
    fn inert_point(&self, h: HWND) -> Option<(i32, i32)> {
        const INERT: &[ControlType] = &[ControlType::Pane, ControlType::Text, ControlType::Group, ControlType::Window,
            ControlType::TitleBar, ControlType::Image, ControlType::Separator, ControlType::StatusBar, ControlType::Custom];
        unsafe {
            let mut r = windows::Win32::Foundation::RECT::default();
            GetWindowRect(h, &mut r).ok()?;
            let (w, ht) = (r.right - r.left, r.bottom - r.top);
            if w < 40 || ht < 40 {
                return None;
            }
            for fy in [3, 10, 20, 35, 50, 65, 80, 95] {
                for fx in [5, 95, 15, 85, 30, 70, 50] {
                    let (x, y) = (r.left + w * fx / 100, r.top + ht * fy / 100);
                    let at = WindowFromPoint(windows::Win32::Foundation::POINT { x, y });
                    if GetAncestor(at, GA_ROOT) != h {
                        continue;
                    }
                    let Ok(e) = self.auto.element_from_point(uiautomation::types::Point::new(x, y)) else { continue };
                    let ct = e.get_control_type().unwrap_or(ControlType::Button);
                    if !INERT.contains(&ct) {
                        continue;
                    }
                    let active = e.get_pattern::<UIInvokePattern>().is_ok()
                        || e.get_pattern::<UITogglePattern>().is_ok()
                        || e.get_pattern::<UIValuePattern>().is_ok()
                        || e.get_pattern::<UISelectionItemPattern>().is_ok();
                    if !active {
                        return Some((x, y));
                    }
                }
            }
            None
        }
    }

    pub fn new() -> Result<Self> {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            // Apps we launch must not inherit our stdio pipes (Rust spawns with bInheritHandles=TRUE),
            // or a caller reading our output waits until those apps exit.
            use windows::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT, HANDLE_FLAGS};
            use windows::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
            for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                if let Ok(h) = GetStdHandle(which) {
                    if !h.is_invalid() {
                        let _ = SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
                    }
                }
            }
        }
        let auto = UIAutomation::new().map_err(|e| anyhow!("UIAutomation init: {e}"))?;
        let mut own_pids = vec![std::process::id()];
        // The console host / terminal that launched us is "own" too: never target it.
        unsafe {
            let con = GetConsoleWindow();
            if !con.is_invalid() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(con, Some(&mut pid));
                own_pids.push(pid);
            }
        }
        kill::install();
        Ok(Self { auto, table: vec![], own_pids, last_own_esc: None })
    }

    fn el(&self, r: ElementRef) -> Result<&UIElement> {
        self.table.get(r.0).ok_or_else(|| anyhow!("stale element ref {}", r.0))
    }

    fn push(&mut self, e: UIElement) -> ElementRef {
        self.table.push(e);
        ElementRef(self.table.len() - 1)
    }

    fn window_info(&self, hwnd: HWND) -> WindowInfo {
        unsafe {
            let mut buf = [0u16; 512];
            let n = GetWindowTextW(hwnd, &mut buf);
            let title = String::from_utf16_lossy(&buf[..n as usize]);
            let mut cbuf = [0u16; 256];
            let n = GetClassNameW(hwnd, &mut cbuf);
            let class = String::from_utf16_lossy(&cbuf[..n as usize]);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            WindowInfo { handle: hwnd.0 as isize, title, class, pid, process: process_name(pid) }
        }
    }

    fn is_terminal(&self, w: &WindowInfo) -> bool {
        // Processes never to act on. The `bj` command line adds Claude.exe (it is usually run from
        // there); the app leaves Claude alone only when told to.
        let excluded = std::env::var("BJ_EXCLUDE_PROCESSES").unwrap_or_default();
        self.own_pids.contains(&w.pid)
            || excluded.split(',').any(|p| !p.trim().is_empty() && w.process.eq_ignore_ascii_case(p.trim()))
            || w.class == "CASCADIA_HOSTING_WINDOW_CLASS"
            || w.class == "ConsoleWindowClass"
            || w.process.eq_ignore_ascii_case("WindowsTerminal.exe")
            // Never act on bungeejump itself (another instance, or the CLI's console).
            || w.process.to_ascii_lowercase().starts_with("bungeejump")
            || w.process.eq_ignore_ascii_case("bj.exe")
    }

    /// Windows' own furniture: taskbar, desktop, Start, search, notifications, task view, the touch
    /// keyboard. Never "the window in front" and never closed (closing the taskbar asks to shut down).
    fn is_shell(w: &WindowInfo) -> bool {
        const CLASSES: &[&str] = &["Shell_TrayWnd", "Shell_SecondaryTrayWnd", "Progman", "WorkerW", "Windows.UI.Core.CoreWindow",
            "XamlExplorerHostIslandWindow", "TopLevelWindowForOverflowXamlIsland", "NotifyIconOverflowWindow", "MultitaskingViewFrame",
            "ForegroundStaging", "TaskListThumbnailWnd", "Shell_InputSwitchTopLevelWindow", "#32768"];
        const PROCS: &[&str] = &["ShellExperienceHost.exe", "StartMenuExperienceHost.exe", "SearchHost.exe", "SearchApp.exe",
            "TextInputHost.exe", "LockApp.exe", "ShellHost.exe"];
        CLASSES.contains(&w.class.as_str()) || PROCS.iter().any(|p| w.process.eq_ignore_ascii_case(p))
    }

    /// Tests only: `BJ_TEST_ONLY_PIDS` lists the processes a test may touch; any other window is refused.
    fn test_guard(w: &WindowInfo) -> Result<()> {
        if let Ok(v) = std::env::var("BJ_TEST_ONLY_PIDS") {
            if !v.split(',').filter_map(|x| x.trim().parse::<u32>().ok()).any(|p| p == w.pid) {
                bail!("test guard: \"{}\" ({}, pid {}) is not a test window", w.title, w.process, w.pid);
            }
        }
        Ok(())
    }

    /// Candidate roots for live queries: foreground window, then other windows of its process.
    fn query_roots(&mut self) -> Result<Vec<UIElement>> {
        let fg = self.foreground_window()?;
        let mut roots = vec![];
        if let Ok(e) = self.auto.element_from_handle(Handle::from(fg.handle)) {
            roots.push(e);
        }
        for w in self.enum_windows(false) {
            if w.pid == fg.pid && w.handle != fg.handle {
                if let Ok(e) = self.auto.element_from_handle(Handle::from(w.handle)) {
                    roots.push(e);
                }
            }
        }
        Ok(roots)
    }

    fn query_once(&mut self, sel: &Selector) -> Result<Vec<UIElement>> {
        let Selector::Query { role, name, name_re, automation_id } = sel else { unreachable!() };
        let roots = self.query_roots()?;
        let cr = self.auto.create_cache_request().map_err(|e| anyhow!("{e}"))?;
        for p in [UIProperty::Name, UIProperty::ControlType, UIProperty::AutomationId, UIProperty::IsOffscreen, UIProperty::IsEnabled] {
            cr.add_property(p).map_err(|e| anyhow!("{e}"))?;
        }
        let cond = self.auto.get_control_view_condition().map_err(|e| anyhow!("{e}"))?;
        let want_role = role.as_deref().map(neutral_role);
        for (root_i, root) in roots.into_iter().enumerate() {
            let Ok(all) = root.find_all_build_cache(TreeScope::Subtree, &cond, &cr) else { continue };
            let mut hits: Vec<(bool, UIElement)> = vec![];
            for e in all {
                let ct = e.get_cached_control_type().unwrap_or(ControlType::Custom);
                if let Some(r) = &want_role {
                    if role_name(ct) != *r {
                        continue;
                    }
                }
                let nm = e.get_cached_name().unwrap_or_default();
                if let Some(n) = name {
                    if !names_match(n, &nm) {
                        continue;
                    }
                }
                if let Some(re) = name_re {
                    if !re.is_match(&nm) {
                        continue;
                    }
                }
                if let Some(a) = automation_id {
                    if e.get_cached_automation_id().unwrap_or_default() != *a {
                        continue;
                    }
                }
                let usable = !e.is_cached_offscreen().unwrap_or(false) && e.is_cached_enabled().unwrap_or(true);
                hits.push((usable, e));
            }
            // Title-bar buttons belong to their own window: never take another window's
            // "Close" (a dialog without one would otherwise close the app's main window).
            if root_i > 0 {
                hits.retain(|(_, e)| {
                    let n = e.get_cached_name().unwrap_or_default().to_lowercase();
                    !matches!(n.as_str(), "close" | "minimize" | "minimise" | "maximize" | "maximise" | "restore" | "close window")
                });
            }
            if !hits.is_empty() {
                // Usable (on-screen, enabled) first. M3 enforces "exactly one" (review C6).
                hits.sort_by_key(|(u, _)| !*u);
                return Ok(hits.into_iter().map(|(_, e)| e).collect());
            }
        }
        Ok(vec![])
    }

    /// Pop-up windows of `w`'s app on top of it (dropdown lists, menus, hover cards, bubbles):
    /// owned by it, or caption-less pop-ups of the same process that overlap it and are smaller.
    /// At most 3, topmost first, with a label for the digest.
    fn snapshot_once(&mut self, w: &WindowInfo) -> Result<Snapshot> {
        let t0 = Instant::now();
        let root = self.auto.element_from_handle(Handle::from(w.handle)).map_err(|e| anyhow!("{e}"))?;
        let cr = self.auto.create_cache_request().map_err(|e| anyhow!("{e}"))?;
        let props = [UIProperty::Name, UIProperty::ControlType, UIProperty::IsOffscreen, UIProperty::IsEnabled,
            UIProperty::AutomationId, UIProperty::IsPassword, UIProperty::ValueValue, UIProperty::BoundingRectangle,
            UIProperty::ToggleToggleState];
        for p in props {
            cr.add_property(p).map_err(|e| anyhow!("{e}"))?;
        }
        let cond = self.auto.get_control_view_condition().map_err(|e| anyhow!("{e}"))?;
        let els = root.find_all_build_cache(TreeScope::Subtree, &cond, &cr).map_err(|e| anyhow!("{e}"))?;
        self.table.clear();
        let mut nodes = Vec::with_capacity(els.len());
        // Pop-ups of the same app above the window: a web page's dropdown list, hover cards, menus,
        // autofill and permission bubbles are top-level windows of their own in Chrome and most
        // apps, outside the window's tree. Their elements follow the window's, after a marker.
        let mut els: Vec<(UIElement, Option<String>)> = els.into_iter().map(|e| (e, None)).collect();
        for (h, label) in self.popups_over(w) {
            let Ok(proot) = self.auto.element_from_handle(Handle::from(h)) else { continue };
            let Ok(pels) = proot.find_all_build_cache(TreeScope::Subtree, &cond, &cr) else { continue };
            // Only a pop-up with something to read (a browser may list a dropdown's options in the
            // page itself and leave its pop-up window empty).
            let readable = pels.iter().skip(1).any(|e| !e.is_cached_offscreen().unwrap_or(false) && !e.get_cached_name().unwrap_or_default().trim().is_empty());
            if !readable {
                continue;
            }
            for (k, e) in pels.into_iter().enumerate() {
                els.push((e, (k == 0).then(|| label.clone())));
            }
        }
        for (i, (e, marker)) in els.into_iter().enumerate() {
            let ct = e.get_cached_control_type().unwrap_or(ControlType::Custom);
            let is_password = e.is_cached_password().unwrap_or(false);
            let value = if is_password {
                None
            } else {
                e.get_cached_property_value(UIProperty::ValueValue).ok().and_then(|v| v.get_string().ok())
            };
            let rect = e.get_cached_bounding_rectangle().map(|r| Rect {
                left: r.get_left(), top: r.get_top(), right: r.get_right(), bottom: r.get_bottom(),
            }).unwrap_or_default();
            let toggled = if matches!(ct, ControlType::CheckBox | ControlType::RadioButton | ControlType::Button | ControlType::MenuItem | ControlType::ListItem | ControlType::TreeItem) {
                e.get_cached_property_value(UIProperty::ToggleToggleState).ok()
                    .and_then(|v| TryInto::<i32>::try_into(&v).ok())
                    .and_then(|n| match n { 0 => Some(false), 1 => Some(true), _ => None })
            } else {
                None
            };
            let (role, name) = match marker {
                Some(label) => ("window".to_string(), label),
                None => (role_name(ct), e.get_cached_name().unwrap_or_default()),
            };
            nodes.push(Node {
                index: i,
                toggled,
                role,
                name,
                value,
                automation_id: e.get_cached_automation_id().unwrap_or_default(),
                enabled: e.is_cached_enabled().unwrap_or(true),
                offscreen: e.is_cached_offscreen().unwrap_or(false),
                is_password,
                rect,
                depth: 0,
            });
            self.table.push(e);
        }
        Ok(Snapshot { window: w.clone(), nodes, took: t0.elapsed() })
    }

    /// A browser page whose content is not in the accessibility tree yet: the page's document
    /// node with nothing inside its area.
    fn empty_web_page(snap: &Snapshot) -> bool {
        const CHROMIUM: &[&str] = &["chrome.exe", "msedge.exe", "brave.exe", "vivaldi.exe", "opera.exe", "arc.exe"];
        if !CHROMIUM.iter().any(|p| snap.window.process.eq_ignore_ascii_case(p)) {
            return false;
        }
        // Every tab has a page (RootWebArea), the new-tab page too: none yet means not built.
        let Some(doc) = snap.nodes.iter().find(|n| n.role == "document" && n.automation_id == "RootWebArea") else {
            return true;
        };
        let r = &doc.rect;
        if r.right - r.left < 50 || r.bottom - r.top < 50 {
            return false;
        }
        !snap.nodes.iter().any(|n| {
            n.index != doc.index && n.role != "window" && n.rect.right > n.rect.left
                && n.rect.left >= r.left && n.rect.top >= r.top && n.rect.right <= r.right && n.rect.bottom <= r.bottom
        })
    }

    fn popups_over(&self, w: &WindowInfo) -> Vec<(isize, String)> {
        let mut out = vec![];
        let main = HWND(w.handle as *mut _);
        let rect = |h: HWND| unsafe {
            let mut r = windows::Win32::Foundation::RECT::default();
            let _ = GetWindowRect(h, &mut r);
            r
        };
        let m = rect(main);
        let area = |r: &windows::Win32::Foundation::RECT| (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
        for p in self.enum_windows(false) {
            if p.handle == w.handle {
                break; // z-order: only windows above it
            }
            if p.pid != w.pid || out.len() >= 3 {
                continue;
            }
            let h = HWND(p.handle as *mut _);
            let r = rect(h);
            let overlaps = r.left < m.right && r.right > m.left && r.top < m.bottom && r.bottom > m.top;
            let (owned, popup) = unsafe {
                let owner = GetWindow(h, GW_OWNER).unwrap_or_default();
                let style = GetWindowLongW(h, GWL_STYLE) as u32;
                (owner == main, style & WS_POPUP.0 != 0 && style & WS_CAPTION.0 != WS_CAPTION.0)
            };
            if !(owned || popup) || !overlaps || area(&r) >= area(&m) {
                continue;
            }
            let what = if p.class == "#32768" { "menu".to_string() } else if p.title.is_empty() { "pop-up".to_string() } else { format!("pop-up “{}”", p.title) };
            out.push((p.handle, format!("{what} open on top of this window (its items follow)")));
        }
        out
    }

    /// Visible, uncloaked, non-tool top-level windows in z-order. Untitled windows (menus, popups)
    /// are included only when `titled_only` is false.
    fn enum_windows(&self, titled_only: bool) -> Vec<WindowInfo> {
        unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
            let v = &mut *(l.0 as *mut Vec<HWND>);
            if IsWindowVisible(h).as_bool() {
                let mut cloaked = 0u32;
                let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
                let mut r = windows::Win32::Foundation::RECT::default();
                let _ = GetWindowRect(h, &mut r);
                if cloaked == 0 && r.right > r.left && r.bottom > r.top {
                    v.push(h);
                }
            }
            BOOL(1)
        }
        let mut v: Vec<HWND> = vec![];
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
        }
        v.into_iter()
            .filter(|h| unsafe {
                let ex = GetWindowLongW(*h, GWL_EXSTYLE) as u32;
                !titled_only || (GetWindowTextLengthW(*h) > 0 && ex & WS_EX_TOOLWINDOW.0 == 0)
            })
            .map(|h| self.window_info(h))
            .collect()
    }

    fn invoke_with_budget(&self, e: &UIElement) -> Result<bool> {
        let (tx, rx) = mpsc::channel();
        let el = SendEl(e.clone());
        std::thread::spawn(move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            }
            let el = el;
            let r = el.0.get_pattern::<UIInvokePattern>().and_then(|p| p.invoke());
            let _ = tx.send(r.map_err(|e| e.to_string()));
        });
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(Ok(())) => Ok(false),
            Ok(Err(e)) => bail!("invoke: {e}"),
            Err(_) => Ok(true), // still running: a modal dialog is probably up; treat as pending
        }
    }

    fn click_element(&mut self, e: &UIElement) -> Result<()> {
        let _ = e.get_pattern::<UIScrollItemPattern>().and_then(|p| p.scroll_into_view());
        let r = e.get_bounding_rectangle().map_err(|e| anyhow!("{e}"))?;
        let rect = Rect { left: r.get_left(), top: r.get_top(), right: r.get_right(), bottom: r.get_bottom() };
        if rect.is_empty() {
            bail!("element has no on-screen rectangle");
        }
        let (x, y) = rect.center();
        self.click(x, y)
    }

    fn press(&mut self, e: &UIElement) -> Result<Performed> {
        let ct = e.get_control_type().unwrap_or(ControlType::Custom);
        if e.get_pattern::<UIInvokePattern>().is_ok() {
            if let Ok(pending) = self.invoke_with_budget(e) {
                return Ok(Performed { via: "invoke", pending });
            }
        }
        if let Ok(p) = e.get_pattern::<UISelectionItemPattern>() {
            if p.select().is_ok() {
                return Ok(Performed { via: "select", pending: false });
            }
        }
        if let Ok(p) = e.get_pattern::<UITogglePattern>() {
            if p.toggle().is_ok() {
                return Ok(Performed { via: "toggle", pending: false });
            }
        }
        if let Ok(p) = e.get_pattern::<UIExpandCollapsePattern>() {
            if p.expand().is_ok() {
                return Ok(Performed { via: "expand", pending: false });
            }
        }
        if matches!(ct, ControlType::MenuItem | ControlType::Button | ControlType::ListItem | ControlType::TreeItem | ControlType::Hyperlink) {
            if let Ok(p) = e.get_pattern::<UILegacyIAccessiblePattern>() {
                if p.do_default_action().is_ok() {
                    return Ok(Performed { via: "default_action", pending: false });
                }
            }
        }
        self.click_element(e)?;
        Ok(Performed { via: "click", pending: false })
    }

    fn set_value(&mut self, e: &UIElement, text: &str) -> Result<Performed> {
        if let Ok(p) = e.get_pattern::<UIValuePattern>() {
            if !p.is_readonly().unwrap_or(true) && p.set_value(text).is_ok() {
                // Read-back: some controls accept SetValue but ignore it (review C6).
                std::thread::sleep(Duration::from_millis(15));
                if p.get_value().map(|v| v == text).unwrap_or(false) {
                    return Ok(Performed { via: "value", pending: false });
                }
            }
        }
        // Fallback: focus, select all, type.
        if e.set_focus().is_err() {
            self.click_element(e)?;
        }
        self.inject_keys("ctrl+a")?;
        if text.is_empty() {
            self.inject_keys("delete")?;
        } else {
            self.inject_text(text)?;
        }
        Ok(Performed { via: "keys", pending: false })
    }

    fn select_option(&mut self, e: &UIElement, option: &str) -> Result<Performed> {
        let ec = e.get_pattern::<UIExpandCollapsePattern>().ok();
        if let Some(p) = &ec {
            let _ = p.expand();
            std::thread::sleep(Duration::from_millis(60));
        } else {
            self.click_element(e)?;
        }
        let q = Selector::Query { role: Some("listitem".into()), name: Some(option.into()), name_re: None, automation_id: None };
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            // Search the combobox's own subtree first, then popups of the process.
            let cond = self.auto.get_control_view_condition().map_err(|e| anyhow!("{e}"))?;
            let mut found: Option<UIElement> = None;
            if let Ok(items) = e.find_all(TreeScope::Descendants, &cond) {
                found = items.into_iter().find(|i| names_match(option, &i.get_name().unwrap_or_default())
                    || i.get_name().unwrap_or_default().to_lowercase().starts_with(&option.to_lowercase()));
            }
            if found.is_none() {
                found = self.query_once(&q)?.into_iter().next();
            }
            if let Some(item) = found {
                let _ = item.get_pattern::<UIScrollItemPattern>().and_then(|p| p.scroll_into_view());
                if let Ok(p) = item.get_pattern::<UISelectionItemPattern>() {
                    if p.select().is_ok() {
                        if let Some(p) = &ec {
                            let _ = p.collapse();
                        }
                        return Ok(Performed { via: "select", pending: false });
                    }
                }
                self.click_element(&item)?;
                return Ok(Performed { via: "click", pending: false });
            }
            if Instant::now() > deadline {
                if let Some(p) = &ec {
                    let _ = p.collapse();
                }
                bail!("option {option:?} not found");
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn find_in_list(&mut self, e: &UIElement, text: &str) -> Result<Performed> {
        let cond = self.auto.get_control_view_condition().map_err(|e| anyhow!("{e}"))?;
        let needle = text.to_lowercase();
        for _ in 0..40 {
            let items = e.find_all(TreeScope::Descendants, &cond).map_err(|e| anyhow!("{e}"))?;
            let hit = items.iter().find(|i| names_match(text, &i.get_name().unwrap_or_default()))
                .or_else(|| items.iter().find(|i| i.get_name().unwrap_or_default().to_lowercase().contains(&needle)));
            if let Some(item) = hit {
                let _ = item.get_pattern::<UIScrollItemPattern>().and_then(|p| p.scroll_into_view());
                if let Ok(p) = item.get_pattern::<UISelectionItemPattern>() {
                    if p.select().is_ok() {
                        let _ = item.set_focus();
                        return Ok(Performed { via: "select", pending: false });
                    }
                }
                self.click_element(item)?;
                return Ok(Performed { via: "click", pending: false });
            }
            // Not realized yet: page down through the list.
            match e.get_pattern::<UIScrollPattern>() {
                Ok(p) => {
                    if p.scroll(ScrollAmount::NoAmount, ScrollAmount::LargeIncrement).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        bail!("no item containing {text:?} in list")
    }

    fn spawn_app(&mut self, app: &str) -> Result<()> {
        let a = app.trim().to_lowercase();
        let target = match a.as_str() {
            "notepad" => "notepad.exe",
            "calculator" | "calc" => "calc.exe",
            "paint" | "mspaint" => "mspaint.exe",
            "file explorer" | "explorer" | "files" => "explorer.exe",
            "settings" => "ms-settings:",
            "edge" | "microsoft edge" | "browser" => "msedge.exe",
            "character map" | "charmap" => "charmap.exe",
            "vs code" | "vscode" | "visual studio code" | "code" => "code",
            "terminal" | "windows terminal" => "wt.exe",
            "word" => "winword.exe",
            "excel" => "excel.exe",
            "outlook" => "outlook.exe",
            "teams" => "ms-teams:",
            _ => {
                let looks_like_target = app.contains(':') || app.contains('\\') || app.contains('/');
                if !looks_like_target {
                    // An installed app by (fuzzy) name; an unknown name is an error, never a guess.
                    let found = apps::find(app).ok_or_else(|| anyhow!("no installed app called \"{app}\""))?;
                    apps::launch(&found)?;
                    return Ok(());
                }
                app
            }
        };
        // `start` resolves App Paths and protocol handlers the way the Run dialog does.
        // No inherited handles: a launched app must not keep our stdout/stderr pipes open.
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", target])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn()
            .with_context(|| format!("launch {app}"))?;
        Ok(())
    }
}

impl Platform for WinPlatform {
    fn target_window(&mut self) -> Result<WindowInfo> {
        let fg = self.foreground_window()?;
        // An invisible foreground (a hidden owner window that got the focus back when its last
        // window closed) is not "in front" either.
        let shown = unsafe { IsWindowVisible(HWND(fg.handle as *mut _)).as_bool() };
        if shown && !self.is_terminal(&fg) && !Self::is_shell(&fg) && !fg.title.is_empty() && Self::test_guard(&fg).is_ok() {
            return Ok(fg);
        }
        // The taskbar, desktop or a console is in front: the topmost real app window under it.
        self.windows()?.into_iter().find(|w| !self.is_terminal(w)).ok_or_else(|| anyhow!("no target window"))
    }

    fn foreground_window(&mut self) -> Result<WindowInfo> {
        let h = unsafe { GetForegroundWindow() };
        if h.is_invalid() {
            bail!("no foreground window");
        }
        Ok(self.window_info(h))
    }

    fn windows(&mut self) -> Result<Vec<WindowInfo>> {
        Ok(self.enum_windows(true)
            .into_iter()
            .filter(|w| !self.is_terminal(w) && !Self::is_shell(w) && Self::test_guard(w).is_ok())
            .collect())
    }

    fn activate(&mut self, w: &WindowInfo) -> Result<()> {
        Self::test_guard(w)?;
        if BACKGROUND.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(()); // leave the user's foreground window alone
        }
        let h = HWND(w.handle as *mut _);
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            // Test switch: go straight to the click fallbacks (as when a shell toast holds the lock).
            let click_only = std::env::var("BJ_ACTIVATE_TEST").as_deref() == Ok("click");
            // Foreground lock: we may only take the foreground right after generating input.
            tap_vk(VK_F24)?;
            if !click_only && SetForegroundWindow(h).as_bool() && GetForegroundWindow() == h {
                return Ok(());
            }
            let fg = GetForegroundWindow();
            let fg_thread = GetWindowThreadProcessId(fg, None);
            let me = GetCurrentThreadId();
            if !click_only {
                let _ = AttachThreadInput(me, fg_thread, true);
                let _ = BringWindowToTop(h);
                let ok = SetForegroundWindow(h).as_bool();
                let _ = AttachThreadInput(me, fg_thread, false);
                if ok || GetForegroundWindow() == h {
                    return Ok(());
                }
            }
            // A shell surface (notification toast, Start, Search) can hold the foreground lock.
            // Fallbacks, in order of side effects: an Alt tap, SwitchToThisWindow, minimize+restore.
            let settle = |h: HWND| {
                for _ in 0..10 {
                    if GetForegroundWindow() == h {
                        return true;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                false
            };
            if !click_only {
                tap_vk(VK_MENU)?;
                let _ = SetForegroundWindow(h);
                if settle(h) {
                    return Ok(());
                }
                SwitchToThisWindow(h, true);
                if settle(h) {
                    return Ok(());
                }
            }
            // Real input always activates: click a point the window itself reports as caption
            // (never a tab, button or content), that nothing else covers; then put the cursor back.
            // Raising in z-order needs no foreground rights; it uncovers the caption for the click.
            let _ = SetWindowPos(h, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            std::thread::sleep(Duration::from_millis(30));
            let cap = if std::env::var("BJ_ACTIVATE_TEST").as_deref() == Ok("click") && std::env::var("BJ_ACTIVATE_NOCAPTION").is_ok() { None } else { caption_point(h) };
            if let Some((x, y)) = cap.or_else(|| self.inert_point(h)) {
                let mut cur = windows::Win32::Foundation::POINT::default();
                let _ = GetCursorPos(&mut cur);
                let r = self.click(x, y);
                let _ = SetCursorPos(cur.x, cur.y);
                r?;
                if settle(h) {
                    return Ok(());
                }
            }
            let _ = ShowWindow(h, SW_MINIMIZE);
            let _ = ShowWindow(h, SW_RESTORE);
            let _ = SetForegroundWindow(h);
            if !settle(h) {
                bail!("could not activate {:?}", w.title);
            }
        }
        Ok(())
    }

    fn launch(&mut self, app: &str) -> Result<bool> {
        let before: Vec<isize> = self.windows()?.iter().map(|w| w.handle).collect();
        self.spawn_app(app)?;
        // Find the app's window (new, or an existing window of that process that gained a tab)
        // and bring it to the front: launched apps often lack foreground rights.
        let exe = app_exe(app);
        let resolved = if exe.is_none() { apps::find(app) } else { None };
        let title_key = if app.trim().to_lowercase().starts_with("ms-settings:") {
            "settings".to_string()
        } else if let Some(r) = &resolved {
            r.name.to_lowercase()
        } else {
            app.trim().to_lowercase()
        };
        // The app's process is usually named after its first distinctive word (Spotify.exe, Figma.exe).
        let proc_key: Option<String> = resolved.as_ref().and_then(|r| {
            crate::names::normalize(&r.name).split(' ').find(|w| w.len() >= 4 && !matches!(*w, "google" | "microsoft")).map(String::from)
        });
        // A new window wins. An existing window of the app is used only when no new one shows up
        // for a while (single-instance apps that reuse their window): otherwise a slow-starting
        // second instance (Paint) would lose to the old window, and keys meant for the new
        // document would go to the user's open one.
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut existing_since: Option<Instant> = None;
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(30));
            // Windows Terminal: started as wt.exe, its window belongs to WindowsTerminal.exe, and
            // terminals are left out of the usual window list (never acted on).
            let term = exe.as_deref().is_some_and(|e| e.eq_ignore_ascii_case("wt.exe"));
            let wins = if term {
                self.enum_windows(true).into_iter().filter(|w| Self::test_guard(w).is_ok()).collect()
            } else {
                self.windows()?
            };
            let matching: Vec<&WindowInfo> = wins.iter()
                .filter(|w| exe.as_deref().map(|e| w.process.eq_ignore_ascii_case(e) || (term && w.process.eq_ignore_ascii_case("WindowsTerminal.exe"))).unwrap_or(false)
                    || w.title.to_lowercase().contains(&title_key)
                    || proc_key.as_deref().is_some_and(|k| w.process.to_lowercase().contains(k)))
                .collect();
            if let Some(w) = matching.iter().find(|w| !before.contains(&w.handle)) {
                let w = (*w).clone();
                let _ = self.activate(&w);
                return Ok(true);
            }
            if let Some(w) = matching.first() {
                let since = *existing_since.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_millis(1800) {
                    let w = (*w).clone();
                    let _ = self.activate(&w);
                    return Ok(false);
                }
            }
        }
        bail!("no window for {app:?} appeared within 8 s")
    }
    fn snapshot(&mut self, w: &WindowInfo) -> Result<Snapshot> {
        // Chrome and Edge build a page's accessibility tree only once something asks for it, and
        // the first answers may hold just the browser's own buttons and an empty page. Read again.
        let t0 = Instant::now();
        let mut snap = self.snapshot_once(w)?;
        for _ in 0..6 {
            if !Self::empty_web_page(&snap) {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
            snap = self.snapshot_once(w)?;
        }
        snap.took = t0.elapsed();
        Ok(snap)
    }

    fn resolve(&mut self, sel: &Selector, timeout: Duration) -> Result<ElementRef> {
        match sel {
            Selector::Index(i) => {
                if *i < self.table.len() {
                    Ok(ElementRef(*i))
                } else {
                    bail!("id out of range")
                }
            }
            Selector::Query { .. } => {
                let deadline = Instant::now() + timeout;
                loop {
                    if let Some(e) = self.query_once(sel)?.into_iter().next() {
                        return Ok(self.push(e));
                    }
                    if Instant::now() >= deadline {
                        bail!("no element matches {sel:?}");
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
        }
    }

    fn describe(&mut self, r: ElementRef) -> Result<Node> {
        let e = self.el(r)?;
        let ct = e.get_control_type().unwrap_or(ControlType::Custom);
        let rect = e.get_bounding_rectangle().map(|r| Rect {
            left: r.get_left(), top: r.get_top(), right: r.get_right(), bottom: r.get_bottom(),
        }).unwrap_or_default();
        Ok(Node {
            index: r.0,
            role: role_name(ct),
            name: e.get_name().unwrap_or_default(),
            value: None,
            automation_id: e.get_automation_id().unwrap_or_default(),
            enabled: e.is_enabled().unwrap_or(true),
            offscreen: e.is_offscreen().unwrap_or(false),
            is_password: e.is_password().unwrap_or(false),
            toggled: None,
            rect,
            depth: 0,
        })
    }

    fn focused(&mut self) -> Result<ElementRef> {
        let e = self.auto.get_focused_element().map_err(|e| anyhow!("{e}"))?;
        Ok(self.push(e))
    }

    fn read_value(&mut self, r: ElementRef) -> Result<Option<String>> {
        let e = self.el(r)?;
        if e.is_password().unwrap_or(false) {
            return Ok(None);
        }
        // Toggle state first: a browser checkbox also has a ValuePattern, with an empty value.
        if let Ok(p) = e.get_pattern::<UITogglePattern>() {
            return Ok(Some(match p.get_toggle_state() {
                Ok(ToggleState::On) => "on".into(),
                Ok(ToggleState::Off) => "off".into(),
                _ => "indeterminate".into(),
            }));
        }
        if let Ok(p) = e.get_pattern::<UIValuePattern>() {
            return Ok(p.get_value().ok());
        }
        if let Ok(p) = e.get_pattern::<UISelectionItemPattern>() {
            return Ok(Some(if p.is_selected().unwrap_or(false) { "selected".into() } else { "unselected".into() }));
        }
        bail!("element has no readable value")
    }

    fn perform(&mut self, r: ElementRef, action: &Action) -> Result<Performed> {
        let e = self.el(r)?.clone();
        match action {
            Action::Press => self.press(&e),
            Action::SetValue(t) => self.set_value(&e, t),
            Action::Select(o) => self.select_option(&e, o),
            Action::Toggle(want) => {
                let p = e.get_pattern::<UITogglePattern>().map_err(|e| anyhow!("not toggleable: {e}"))?;
                let is_on = |p: &UITogglePattern| matches!(p.get_toggle_state(), Ok(ToggleState::On));
                if is_on(&p) == *want {
                    return Ok(Performed { via: "toggle", pending: false });
                }
                // Toggle once, then wait for the state to change: re-reading immediately can see the
                // old value and toggle twice.
                p.toggle().map_err(|e| anyhow!("{e}"))?;
                let deadline = Instant::now() + Duration::from_millis(600);
                while Instant::now() < deadline {
                    if is_on(&p) == *want {
                        return Ok(Performed { via: "toggle", pending: false });
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                bail!("toggle did not reach requested state (three-state control?)")
            }
            Action::Focus => {
                if e.set_focus().is_err() {
                    self.click_element(&e)?;
                    return Ok(Performed { via: "click", pending: false });
                }
                // Focusing a list or tree item the way a keyboard would also selects it, so that
                // commands like F2 or Delete act on it.
                if let Ok(p) = e.get_pattern::<UISelectionItemPattern>() {
                    if !p.is_selected().unwrap_or(true) {
                        let _ = p.select();
                        return Ok(Performed { via: "focus+select", pending: false });
                    }
                }
                Ok(Performed { via: "focus", pending: false })
            }
            Action::Expand => {
                let p = e.get_pattern::<UIExpandCollapsePattern>().map_err(|e| anyhow!("not expandable: {e}"))?;
                p.expand().map_err(|e| anyhow!("{e}"))?;
                Ok(Performed { via: "expand", pending: false })
            }
            Action::ScrollIntoView => {
                e.get_pattern::<UIScrollItemPattern>().and_then(|p| p.scroll_into_view()).map_err(|e| anyhow!("{e}"))?;
                Ok(Performed { via: "scroll_into_view", pending: false })
            }
            Action::Scroll { down, amount } => {
                if let Ok(p) = e.get_pattern::<UIScrollPattern>() {
                    let amt = if *down { ScrollAmount::LargeIncrement } else { ScrollAmount::LargeDecrement };
                    for _ in 0..*amount {
                        p.scroll(ScrollAmount::NoAmount, amt).map_err(|e| anyhow!("{e}"))?;
                    }
                    return Ok(Performed { via: "scroll", pending: false });
                }
                let r = e.get_bounding_rectangle().map_err(|e| anyhow!("{e}"))?;
                let (x, y) = ((r.get_left() + r.get_right()) / 2, (r.get_top() + r.get_bottom()) / 2);
                wheel(x, y, if *down { -120 } else { 120 } * (*amount as i32))?;
                Ok(Performed { via: "wheel", pending: false })
            }
            Action::FindInList(t) => self.find_in_list(&e, t),
        }
    }

    fn inject_text(&mut self, text: &str) -> Result<()> {
        let mode = std::env::var("BJ_TEXT_MODE").unwrap_or_default();
        // Paste only into a text field: ctrl+v elsewhere has its own meaning (a file manager pastes
        // the clipboard as a new file, a list pastes items).
        let in_text_field = self.auto.get_focused_element().ok().map(|e| {
            let editable_value = e.get_pattern::<UIValuePattern>().ok().map(|p| !p.is_readonly().unwrap_or(true)).unwrap_or(false);
            match e.get_control_type() {
                Ok(ControlType::Edit) | Ok(ControlType::Document) => true,
                Ok(ControlType::ComboBox) => editable_value,
                _ => false,
            }
        }).unwrap_or(false);
        let paste = in_text_field && match mode.as_str() {
            "type" => false,
            "paste" => true,
            _ => text.chars().count() >= 8,
        };
        if paste {
            // Watch the focused field so the clipboard is restored only after the paste landed.
            let field = self.auto.get_focused_element().ok();
            let read = move || -> Option<String> {
                field.as_ref()?.get_pattern::<UIValuePattern>().ok()?.get_value().ok()
            };
            let before = read();
            let changed_at = std::cell::Cell::new(None);
            // None: the field has no readable value, so paste_text falls back to a fixed delay.
            let landed = || crate::paste_landed(text, &before, read(), &changed_at);
            match clipboard::paste_text(text, |chord| self.inject_keys(chord), landed) {
                Ok(()) => return Ok(()),
                // After ctrl+v was sent, typing as well could insert the text twice: fail the step.
                Err(e) if e.to_string().contains("did not appear") => return Err(e),
                Err(e) => eprintln!("[paste unavailable ({e}); typing instead]"),
            }
        }
        type_keys(text)
    }

    fn paste_anywhere(&mut self, text: &str) -> Result<()> {
        // A canvas has no value to watch: give the app a second to read the clipboard (web apps
        // read it in their paste handler, then parse), then put the user's clipboard back.
        let start = Instant::now();
        clipboard::paste_text(text, |chord| self.inject_keys(chord), move || Some(start.elapsed() >= Duration::from_millis(1100)))
    }

    fn paste_image(&mut self, rgba: &[u8], w: u32, h: u32) -> Result<()> {
        clipboard::paste_image(rgba, w, h, |chord| self.inject_keys(chord))
    }

    fn inject_keys(&mut self, chord: &str) -> Result<()> {
        let parts: Vec<String> = chord.split('+').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            bail!("empty key chord");
        }
        if std::env::var_os("BJ_TEST_ONLY_PIDS").is_some() {
            let fg = self.foreground_window()?;
            Self::test_guard(&fg)?;
        }
        let mut vks = vec![];
        for p in &parts {
            vks.push(vk_for(p).ok_or_else(|| anyhow!("unknown key {p:?}"))?);
        }
        if vks.last() == Some(&VK_ESCAPE) {
            self.last_own_esc = Some(Instant::now());
        }
        // Real scan codes: browsers derive KeyboardEvent.code from them, and web apps (Figma's tool
        // shortcuts) ignore keys whose code is empty.
        let scan = |vk: VIRTUAL_KEY| unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16 };
        let mut inputs = vec![];
        for vk in &vks {
            inputs.push(key_input(*vk, scan(*vk), ext_flag(*vk)));
        }
        send(&inputs)?;
        // A short hold, like a real key press: some apps (web apps in particular) drop a key whose
        // down and up arrive in the same instant.
        std::thread::sleep(Duration::from_millis(12));
        let ups: Vec<INPUT> = vks.iter().rev().map(|vk| key_input(*vk, scan(*vk), ext_flag(*vk) | KEYEVENTF_KEYUP)).collect();
        send(&ups)
    }

    fn click(&mut self, x: i32, y: i32) -> Result<()> {
        let (vx, vy, vw, vh) = unsafe {
            (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN),
             GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN))
        };
        let nx = ((x - vx) as i64 * 65535 / (vw.max(2) - 1) as i64) as i32;
        let ny = ((y - vy) as i64 * 65535 / (vh.max(2) - 1) as i64) as i32;
        let base = MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        send(&[
            mouse_input(nx, ny, 0, base | MOUSEEVENTF_MOVE),
            mouse_input(nx, ny, 0, base | MOUSEEVENTF_LEFTDOWN),
            mouse_input(nx, ny, 0, base | MOUSEEVENTF_LEFTUP),
        ])
    }

    fn pointer(&mut self, p: &Pointer) -> Result<()> {
        let abs = |x: i32, y: i32| -> (i32, i32) {
            let (vx, vy, vw, vh) = unsafe {
                (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN),
                 GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN))
            };
            (((x - vx) as i64 * 65535 / (vw.max(2) - 1) as i64) as i32, ((y - vy) as i64 * 65535 / (vh.max(2) - 1) as i64) as i32)
        };
        let base = MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        let buttons = |b: &str| -> Result<(MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS)> {
            Ok(match b {
                "" | "left" => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
                "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
                "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
                other => bail!("unknown mouse button {other:?}"),
            })
        };
        match p {
            Pointer::Click { x, y, button, count } => {
                let (nx, ny) = abs(*x, *y);
                let (d, u) = buttons(button)?;
                let mut v = vec![mouse_input(nx, ny, 0, base | MOUSEEVENTF_MOVE)];
                for _ in 0..(*count).clamp(1, 3) {
                    v.push(mouse_input(nx, ny, 0, base | d));
                    v.push(mouse_input(nx, ny, 0, base | u));
                }
                send(&v)
            }
            Pointer::Drag { from, to, button } => {
                let (d, u) = buttons(button)?;
                let (fx, fy) = abs(from.0, from.1);
                send(&[mouse_input(fx, fy, 0, base | MOUSEEVENTF_MOVE), mouse_input(fx, fy, 0, base | d)])?;
                std::thread::sleep(Duration::from_millis(40));
                // Many small moves: canvas apps (Figma, Paint) track the path, not just the end point.
                let dist = (((to.0 - from.0).pow(2) + (to.1 - from.1).pow(2)) as f32).sqrt();
                let n = ((dist / 10.0) as i32).clamp(6, 60);
                let mut res = Ok(());
                for i in 1..=n {
                    let t = i as f32 / n as f32;
                    let (x, y) = (from.0 + ((to.0 - from.0) as f32 * t) as i32, from.1 + ((to.1 - from.1) as f32 * t) as i32);
                    let (ax, ay) = abs(x, y);
                    res = send(&[mouse_input(ax, ay, 0, base | MOUSEEVENTF_MOVE)]);
                    if res.is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(6));
                }
                std::thread::sleep(Duration::from_millis(30));
                let (tx, ty) = abs(to.0, to.1);
                // Always release the button, even after a kill, so no button stays held down.
                let up = mouse_input(tx, ty, 0, base | u);
                unsafe {
                    SendInput(&[up], std::mem::size_of::<INPUT>() as i32);
                }
                res
            }
            Pointer::Scroll { x, y, clicks } => {
                let (nx, ny) = abs(*x, *y);
                send(&[mouse_input(nx, ny, 0, base | MOUSEEVENTF_MOVE), mouse_input(0, 0, -clicks * 120, MOUSEEVENTF_WHEEL)])
            }
            Pointer::Hover { x, y } => {
                let (nx, ny) = abs(*x, *y);
                send(&[mouse_input(nx, ny, 0, base | MOUSEEVENTF_MOVE)])
            }
        }
    }

    fn apps(&mut self) -> Vec<App> {
        apps::all()
    }

    fn open_url(&mut self, url: &str, browser: Option<&str>) -> Result<()> {
        let url = url.trim();
        let low = url.to_lowercase();
        let url = if low.starts_with("http://") || low.starts_with("https://") || low.starts_with("mailto:") {
            url.to_string()
        } else {
            format!("https://{url}")
        };
        if url.contains(char::is_whitespace) {
            bail!("not a web address: {url:?}");
        }
        let exe = browser.map(|b| match b.trim().to_lowercase().as_str() {
            "chrome" | "google chrome" => "chrome.exe",
            "edge" | "microsoft edge" => "msedge.exe",
            "firefox" | "mozilla firefox" => "firefox.exe",
            "brave" => "brave.exe",
            "opera" => "opera.exe",
            "vivaldi" => "vivaldi.exe",
            _ => "",
        }).filter(|e| !e.is_empty());
        let ok = match exe {
            Some(e) => apps::shell_open(e, Some(&url)).is_ok() || apps::shell_open(&url, None).is_ok(),
            None => apps::shell_open(&url, None).is_ok(),
        };
        if !ok {
            bail!("could not open {url}");
        }
        // Bring the browser window to the front (it often opens behind without foreground rights).
        let browsers = ["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "comet.exe", "arc.exe"];
        let deadline = Instant::now() + Duration::from_millis(2500);
        std::thread::sleep(Duration::from_millis(150));
        while Instant::now() < deadline {
            let top = self.windows()?.into_iter().find(|w| {
                let p = w.process.to_lowercase();
                match exe {
                    Some(e) => p == e,
                    None => browsers.contains(&p.as_str()),
                }
            });
            if let Some(w) = top {
                let _ = self.activate(&w);
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        Ok(())
    }

    fn value_exists(&mut self, role: Option<&str>, re: &regex::Regex) -> Result<bool> {
        let want_role = role.map(neutral_role);
        let roots = self.query_roots()?;
        let cr = self.auto.create_cache_request().map_err(|e| anyhow!("{e}"))?;
        for p in [UIProperty::ControlType, UIProperty::ValueValue, UIProperty::IsPassword] {
            cr.add_property(p).map_err(|e| anyhow!("{e}"))?;
        }
        let cond = self.auto.get_control_view_condition().map_err(|e| anyhow!("{e}"))?;
        for root in roots {
            let Ok(all) = root.find_all_build_cache(TreeScope::Subtree, &cond, &cr) else { continue };
            for e in all {
                if e.is_cached_password().unwrap_or(false) {
                    continue;
                }
                let ct = e.get_cached_control_type().unwrap_or(ControlType::Custom);
                if want_role.as_ref().is_some_and(|r| role_name(ct) != *r) {
                    continue;
                }
                if matches!(ct, ControlType::Document) {
                    continue; // document bodies are user content, not UI state
                }
                let v = e.get_cached_property_value(UIProperty::ValueValue).ok().and_then(|v| v.get_string().ok()).unwrap_or_default();
                if !v.is_empty() && re.is_match(&v) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn count(&mut self, sel: &Selector) -> Result<usize> {
        match sel {
            Selector::Index(_) => Ok(1),
            Selector::Query { .. } => Ok(self
                .query_once(sel)?
                .iter()
                .filter(|e| !e.is_offscreen().unwrap_or(false) && e.is_enabled().unwrap_or(true))
                .count()),
        }
    }

    fn app_windows(&mut self, app: &str) -> Result<Vec<WindowInfo>> {
        let exe = app_exe(app);
        let al = app.trim().to_lowercase();
        let me = std::process::id();
        Ok(self.windows()?.into_iter().filter(|w| {
            w.pid != me
                && (exe.as_deref().is_some_and(|e| w.process.eq_ignore_ascii_case(e))
                    || w.process.to_lowercase().trim_end_matches(".exe") == al
                    || w.title.to_lowercase().ends_with(&format!("- {al}"))
                    || w.title.to_lowercase() == al)
        }).collect())
    }

    fn close_window(&mut self, w: &WindowInfo) -> Result<()> {
        if kill::requested() {
            bail!("KILLED");
        }
        if w.pid == std::process::id() {
            bail!("that is bungeejump's own window");
        }
        if Self::is_shell(w) {
            bail!("that is part of Windows ({}), not an app window", w.class);
        }
        Self::test_guard(w)?;
        let h = HWND(w.handle as *mut _);
        unsafe {
            if !IsWindow(Some(h)).as_bool() {
                bail!("the window is already closed");
            }
            PostMessageW(Some(h), WM_CLOSE, windows::Win32::Foundation::WPARAM(0), LPARAM(0)).map_err(|e| anyhow!("close: {e}"))?;
        }
        kill::note_injected();
        Ok(())
    }

    fn place_window(&mut self, w: &WindowInfo, place: &str) -> Result<()> {
        Self::test_guard(w)?;
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Dwm::DWMWA_EXTENDED_FRAME_BOUNDS;
        use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST};
        if kill::requested() {
            bail!("KILLED");
        }
        let h = HWND(w.handle as *mut _);
        let work = |m: HMONITOR| unsafe {
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(m, &mut mi);
            mi.rcWork
        };
        unsafe {
            if !IsWindow(Some(h)).as_bool() {
                bail!("the window is gone");
            }
            if place == "maximize" {
                let _ = ShowWindow(h, SW_MAXIMIZE);
                kill::note_injected();
                return Ok(());
            }
            let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
            let was_max = IsZoomed(h).as_bool();
            if was_max || IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let mut wr = RECT::default();
            let _ = GetWindowRect(h, &mut wr);
            // The visible frame: Windows 10/11 windows have invisible resize borders around it.
            let mut fr = wr;
            let _ = DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fr as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32);
            let (bl, bt, br, bb) = (fr.left - wr.left, fr.top - wr.top, wr.right - fr.right, wr.bottom - fr.bottom);
            let a = work(mon);
            let (aw, ah) = (a.right - a.left, a.bottom - a.top);
            let (x, y, cw, ch) = match place {
                "next-monitor" => {
                    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> BOOL {
                        (*(l.0 as *mut Vec<HMONITOR>)).push(m);
                        BOOL(1)
                    }
                    let mut mons: Vec<HMONITOR> = vec![];
                    let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut mons as *mut _ as isize));
                    if mons.len() < 2 {
                        bail!("there is only one screen");
                    }
                    let i = mons.iter().position(|m| *m == mon).unwrap_or(0);
                    let b = work(mons[(i + 1) % mons.len()]);
                    // Same place and size relative to the work area, on the next screen.
                    let (bw, bh) = (b.right - b.left, b.bottom - b.top);
                    let fx = (fr.left - a.left) as f32 / aw as f32;
                    let fy = (fr.top - a.top) as f32 / ah as f32;
                    let fw = ((fr.right - fr.left) as f32 / aw as f32).min(1.0);
                    let fh = ((fr.bottom - fr.top) as f32 / ah as f32).min(1.0);
                    let r = (b.left + (fx * bw as f32) as i32, b.top + (fy * bh as f32) as i32, (fw * bw as f32) as i32, (fh * bh as f32) as i32);
                    if was_max {
                        let _ = SetWindowPos(h, None, r.0 - bl, r.1 - bt, r.2 + bl + br, r.3 + bt + bb, SWP_NOZORDER | SWP_NOACTIVATE);
                        let _ = ShowWindow(h, SW_MAXIMIZE);
                        kill::note_injected();
                        return Ok(());
                    }
                    r
                }
                _ => {
                    let place = if place == "quarter" {
                        // The corner nearest the window's centre.
                        let (cx, cy) = ((fr.left + fr.right) / 2, (fr.top + fr.bottom) / 2);
                        match (cx < a.left + aw / 2, cy < a.top + ah / 2) {
                            (true, true) => "top-left",
                            (false, true) => "top-right",
                            (true, false) => "bottom-left",
                            (false, false) => "bottom-right",
                        }
                    } else {
                        place
                    };
                    let (hw, hh, tw) = (aw / 2, ah / 2, aw / 3);
                    match place {
                        "left" => (a.left, a.top, hw, ah),
                        "right" => (a.left + hw, a.top, aw - hw, ah),
                        "top" => (a.left, a.top, aw, hh),
                        "bottom" => (a.left, a.top + hh, aw, ah - hh),
                        "top-left" => (a.left, a.top, hw, hh),
                        "top-right" => (a.left + hw, a.top, aw - hw, hh),
                        "bottom-left" => (a.left, a.top + hh, hw, ah - hh),
                        "bottom-right" => (a.left + hw, a.top + hh, aw - hw, ah - hh),
                        "left-third" => (a.left, a.top, tw, ah),
                        "center-third" => (a.left + tw, a.top, tw, ah),
                        "right-third" => (a.left + 2 * tw, a.top, aw - 2 * tw, ah),
                        "center" => {
                            let (cw, ch) = ((aw * 2 / 3).min(fr.right - fr.left).max(aw / 3), (ah * 3 / 4).min(fr.bottom - fr.top).max(ah / 3));
                            (a.left + (aw - cw) / 2, a.top + (ah - ch) / 2, cw, ch)
                        }
                        other => bail!("unknown place {other:?}"),
                    }
                }
            };
            SetWindowPos(h, None, x - bl, y - bt, cw + bl + br, ch + bt + bb, SWP_NOZORDER | SWP_NOACTIVATE).map_err(|e| anyhow!("move window: {e}"))?;
        }
        kill::note_injected();
        Ok(())
    }

    fn switch_to(&mut self, app: &str) -> Result<Option<WindowInfo>> {
        let found = self.app_windows(app)?.into_iter().next();
        if let Some(w) = &found {
            self.activate(w)?;
        }
        Ok(found)
    }

    fn set_window_state(&mut self, w: &WindowInfo, state: &str) -> Result<()> {
        let cmd = match state {
            "minimize" => SW_MINIMIZE,
            "maximize" => SW_MAXIMIZE,
            "restore" => SW_RESTORE,
            other => bail!("unknown window state {other}"),
        };
        unsafe {
            let _ = ShowWindow(HWND(w.handle as *mut _), cmd);
        }
        kill::note_injected();
        Ok(())
    }

    fn volume(&mut self) -> Result<(f32, bool)> {
        audio::with_endpoint(|v| unsafe { Ok((v.GetMasterVolumeLevelScalar()?, v.GetMute()?.as_bool())) })
    }

    fn set_volume(&mut self, level: Option<f32>, mute: Option<bool>) -> Result<()> {
        if kill::requested() {
            bail!("KILLED");
        }
        audio::with_endpoint(|v| unsafe {
            if let Some(l) = level {
                v.SetMasterVolumeLevelScalar(l.clamp(0.0, 1.0), std::ptr::null())?;
            }
            if let Some(m) = mute {
                v.SetMute(m, std::ptr::null())?;
            }
            Ok(())
        })?;
        kill::note_injected();
        Ok(())
    }

    fn readable_count(&mut self, w: &WindowInfo) -> Result<usize> {
        let root = self.auto.element_from_handle(Handle::from(w.handle)).map_err(|e| anyhow!("{e}"))?;
        let cr = self.auto.create_cache_request().map_err(|e| anyhow!("{e}"))?;
        for p in [UIProperty::Name, UIProperty::IsOffscreen] {
            cr.add_property(p).map_err(|e| anyhow!("{e}"))?;
        }
        let cond = self.auto.get_control_view_condition().map_err(|e| anyhow!("{e}"))?;
        let all = root.find_all_build_cache(TreeScope::Descendants, &cond, &cr).map_err(|e| anyhow!("{e}"))?;
        Ok(all.iter().filter(|e| !e.is_cached_offscreen().unwrap_or(false) && !e.get_cached_name().unwrap_or_default().trim().is_empty()).count())
    }

    fn kill_requested(&mut self) -> bool {
        let _ = self.last_own_esc;
        kill::requested()
    }

    fn capture(&mut self, w: &WindowInfo, max_edge: u32) -> Result<Shot> {
        shot::capture(HWND(w.handle as *mut _), max_edge)
    }

    fn highlight(&mut self, rect: Rect, label: &str, ms: u64) {
        crate::glow::target(rect, label.to_string(), ms);
    }

    fn set_background(&mut self, on: bool) {
        BACKGROUND.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    fn arm_kill(&mut self) {
        kill::arm();
    }

    fn disarm_kill(&mut self) {
        kill::disarm();
    }

    fn kill_stats(&mut self) -> Option<(u64, u64)> {
        kill::stats()
    }
}

pub fn role_name(ct: ControlType) -> String {
    format!("{ct:?}").to_lowercase()
}

fn process_name(pid: u32) -> String {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        full.rsplit('\\').next().unwrap_or("").to_string()
    }
}

/// Keystroke typing.
fn type_keys(text: &str) -> Result<()> {
    // Type like a keyboard: characters on the active layout go as real keystrokes (scan code +
    // VK, with Shift when needed). Editors with text services (Notepad's TSF editor, suggestion
    // UIs) mis-handle bursts of VK_PACKET and drop or repeat characters. Characters the layout
    // cannot produce, or that need AltGr, fall back to KEYEVENTF_UNICODE.
    let gap = std::env::var("BJ_TYPE_GAP_US").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(1000);
    let layout = unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None)) };
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        let mut inputs: Vec<INPUT> = Vec::with_capacity(4);
        let mut n = 1;
        let special = match u {
            0x0D => {
                if units.get(i + 1) == Some(&0x0A) {
                    n = 2;
                }
                Some(VK_RETURN)
            }
            0x0A => Some(VK_RETURN),
            0x09 => Some(VK_TAB),
            _ => None,
        };
        let scan_of = |vk: VIRTUAL_KEY| unsafe { MapVirtualKeyExW(vk.0 as u32, MAPVK_VK_TO_VSC, Some(layout)) as u16 };
        if let Some(vk) = special {
            inputs.push(key_input(vk, scan_of(vk), KEYBD_EVENT_FLAGS(0)));
            inputs.push(key_input(vk, scan_of(vk), KEYEVENTF_KEYUP));
        } else {
            let r = if (0xD800..0xE000).contains(&u) { -1 } else { unsafe { VkKeyScanExW(u, layout) } };
            let (vk, mods) = ((r & 0xff) as u16, ((r >> 8) & 0xff) as u8);
            if r != -1 && vk != 0xff && mods & 0b110 == 0 {
                let vk = VIRTUAL_KEY(vk);
                let shift = mods & 1 != 0;
                if shift {
                    inputs.push(key_input(VK_LSHIFT, scan_of(VK_LSHIFT), KEYBD_EVENT_FLAGS(0)));
                }
                inputs.push(key_input(vk, scan_of(vk), KEYBD_EVENT_FLAGS(0)));
                inputs.push(key_input(vk, scan_of(vk), KEYEVENTF_KEYUP));
                if shift {
                    inputs.push(key_input(VK_LSHIFT, scan_of(VK_LSHIFT), KEYEVENTF_KEYUP));
                }
            } else {
                if (0xD800..0xDC00).contains(&u) && i + 1 < units.len() {
                    n = 2;
                }
                for &c in &units[i..i + n] {
                    inputs.push(key_input(VIRTUAL_KEY(0), c, KEYEVENTF_UNICODE));
                }
                for &c in &units[i..i + n] {
                    inputs.push(key_input(VIRTUAL_KEY(0), c, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                }
            }
        }
        send(&inputs)?;
        i += n;
        if gap > 0 && i < units.len() {
            std::thread::sleep(Duration::from_micros(gap));
        }
    }
    Ok(())
}

fn key_input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: INJECT_TAG },
        },
    }
}

fn mouse_input(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: INJECT_TAG },
        },
    }
}

/// Background mode (see [`Platform::set_background`]): no synthetic mouse or keyboard input.
pub static BACKGROUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn send(inputs: &[INPUT]) -> Result<()> {
    // The kill switch is checked before every injected event batch: at most one batch (one
    // character, one chord) can follow a real Esc.
    if kill::requested() {
        bail!("KILLED");
    }
    if BACKGROUND.load(std::sync::atomic::Ordering::SeqCst) {
        bail!("this step needs the mouse or keyboard, but background mode is on (bungeejump only uses accessibility actions there)");
    }
    let n = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    kill::note_injected();
    if n as usize != inputs.len() {
        bail!("SendInput injected {n}/{} events (blocked by UIPI or a secure desktop?)", inputs.len());
    }
    Ok(())
}

fn tap_vk(vk: VIRTUAL_KEY) -> Result<()> {
    send(&[key_input(vk, 0, KEYBD_EVENT_FLAGS(0)), key_input(vk, 0, KEYEVENTF_KEYUP)])
}

fn wheel(x: i32, y: i32, delta: i32) -> Result<()> {
    unsafe {
        let _ = SetCursorPos(x, y);
    }
    send(&[mouse_input(0, 0, delta, MOUSEEVENTF_WHEEL)])
}

fn ext_flag(vk: VIRTUAL_KEY) -> KEYBD_EVENT_FLAGS {
    match vk {
        VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT | VK_INSERT | VK_DELETE => KEYEVENTF_EXTENDEDKEY,
        _ => KEYBD_EVENT_FLAGS(0),
    }
}

fn vk_for(k: &str) -> Option<VIRTUAL_KEY> {
    Some(match k {
        "ctrl" | "control" => VK_CONTROL,
        "shift" => VK_SHIFT,
        "alt" => VK_MENU,
        "win" | "cmd" | "meta" | "super" => VK_LWIN,
        "enter" | "return" => VK_RETURN,
        "esc" | "escape" => VK_ESCAPE,
        "tab" => VK_TAB,
        "space" => VK_SPACE,
        "backspace" => VK_BACK,
        "delete" | "del" => VK_DELETE,
        "insert" | "ins" => VK_INSERT,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" | "pgup" => VK_PRIOR,
        "pagedown" | "pgdn" => VK_NEXT,
        "up" => VK_UP,
        "down" => VK_DOWN,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "plus" | "=" => VK_OEM_PLUS,
        "minus" | "-" => VK_OEM_MINUS,
        "," | "comma" => VK_OEM_COMMA,
        "." | "period" => VK_OEM_PERIOD,
        "/" => VK_OEM_2,
        "apps" | "menu" => VK_APPS,
        "volume_up" | "volumeup" => VK_VOLUME_UP,
        "volume_down" | "volumedown" => VK_VOLUME_DOWN,
        "volume_mute" | "mute" => VK_VOLUME_MUTE,
        "media_play_pause" | "playpause" => VK_MEDIA_PLAY_PAUSE,
        "media_next" | "nexttrack" => VK_MEDIA_NEXT_TRACK,
        "media_prev" | "prevtrack" => VK_MEDIA_PREV_TRACK,
        s if s.len() == 1 => {
            let c = s.chars().next()?.to_ascii_uppercase();
            if c.is_ascii_alphanumeric() {
                VIRTUAL_KEY(c as u16)
            } else {
                return None;
            }
        }
        s if s.starts_with('f') && s.len() <= 3 => {
            let n: u16 = s[1..].parse().ok()?;
            if (1..=24).contains(&n) {
                VIRTUAL_KEY(VK_F1.0 + n - 1)
            } else {
                return None;
            }
        }
        _ => return None,
    })
}

/// Executable that hosts an app, for finding its window after launch.
fn app_exe(app: &str) -> Option<String> {
    Some(match app.trim().to_lowercase().as_str() {
        "notepad" => "Notepad.exe",
        "calculator" | "calc" => "CalculatorApp.exe",
        "paint" | "mspaint" => "mspaint.exe",
        "file explorer" | "explorer" | "files" => "explorer.exe",
        "settings" => "SystemSettings.exe",
        "edge" | "microsoft edge" | "browser" => "msedge.exe",
        "character map" | "charmap" => "charmap.exe",
        "vs code" | "vscode" | "visual studio code" | "code" => "Code.exe",
        "word" => "WINWORD.EXE",
        "excel" => "EXCEL.EXE",
        "outlook" => "olk.exe",
        _ => return None,
    }.to_string())
}

mod clipboard {
    //! Paste text through the clipboard, keeping the user's clipboard intact.
    use anyhow::{anyhow, bail, Result};
    use std::time::Duration;
    use windows::core::w;
    use windows::Win32::Foundation::{HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    struct Open;
    impl Open {
        fn new() -> Result<Open> {
            for _ in 0..20 {
                if unsafe { OpenClipboard(None) }.is_ok() {
                    return Ok(Open);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            bail!("clipboard busy")
        }
    }
    impl Drop for Open {
        fn drop(&mut self) {
            let _ = unsafe { CloseClipboard() };
        }
    }

    /// Every clipboard format the user had, as raw bytes, so pasting never loses their data.
    /// GDI-handle formats are skipped: Windows re-synthesizes them from the DIB/metafile formats.
    fn save_all() -> Result<Vec<(u32, Vec<u8>)>> {
        const GDI: [u32; 6] = [2, 3, 9, 14, 0x82, 0x8E]; // BITMAP, METAFILEPICT, PALETTE, ENHMETAFILE, DSP*
        let mut out = vec![];
        let mut f = 0u32;
        loop {
            f = unsafe { EnumClipboardFormats(f) };
            if f == 0 {
                break;
            }
            if GDI.contains(&f) {
                continue;
            }
            if f == 0x80 {
                bail!("clipboard is owner-drawn");
            }
            unsafe {
                let Ok(h) = GetClipboardData(f) else { continue };
                let g = HGLOBAL(h.0);
                let n = GlobalSize(g);
                let p = GlobalLock(g) as *const u8;
                if p.is_null() || n == 0 {
                    continue;
                }
                out.push((f, std::slice::from_raw_parts(p, n).to_vec()));
                let _ = GlobalUnlock(g);
            }
        }
        Ok(out)
    }

    fn restore_all(saved: &[(u32, Vec<u8>)]) -> Result<()> {
        unsafe {
            EmptyClipboard().map_err(|e| anyhow!("{e}"))?;
            for (f, bytes) in saved {
                let g = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| anyhow!("{e}"))?;
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(g) as *mut u8, bytes.len());
                let _ = GlobalUnlock(g);
                let _ = SetClipboardData(*f, Some(HANDLE(g.0)));
            }
        }
        Ok(())
    }

    fn put(units: &[u16]) -> Result<()> {
        unsafe {
            EmptyClipboard().map_err(|e| anyhow!("{e}"))?;
            let g = GlobalAlloc(GMEM_MOVEABLE, (units.len() + 1) * 2).map_err(|e| anyhow!("{e}"))?;
            let p = GlobalLock(g) as *mut u16;
            std::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len());
            *p.add(units.len()) = 0;
            let _ = GlobalUnlock(g);
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(g.0))).map_err(|e| anyhow!("{e}"))?;
            // Keep agent text out of clipboard history, cloud clipboard and clipboard monitors.
            mark_private();
        }
        Ok(())
    }

    /// Keep what bungeejump puts on the clipboard out of clipboard history and cloud clipboard.
    unsafe fn mark_private() {
        for name in [w!("ExcludeClipboardContentFromMonitorProcessing"), w!("CanIncludeInClipboardHistory"), w!("CanUploadToCloudClipboard")] {
            let fmt = RegisterClipboardFormatW(name);
            let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, 4) else { continue };
            *(GlobalLock(g) as *mut u32) = 0;
            let _ = GlobalUnlock(g);
            let _ = SetClipboardData(fmt, Some(HANDLE(g.0)));
        }
    }

    fn put_dib(rgba: &[u8], w: u32, h: u32) -> Result<()> {
        let dib = dib(rgba, w, h);
        unsafe {
            EmptyClipboard().map_err(|e| anyhow!("{e}"))?;
            let g = GlobalAlloc(GMEM_MOVEABLE, dib.len()).map_err(|e| anyhow!("{e}"))?;
            std::ptr::copy_nonoverlapping(dib.as_ptr(), GlobalLock(g) as *mut u8, dib.len());
            let _ = GlobalUnlock(g);
            SetClipboardData(8 /* CF_DIB */, Some(HANDLE(g.0))).map_err(|e| anyhow!("{e}"))?;
            mark_private();
        }
        Ok(())
    }

    /// RGBA pixels as a CF_DIB (24-bit, bottom-up: what every painting app reads).
    pub fn dib(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
        let stride = ((w * 3 + 3) & !3) as usize;
        let mut dib = Vec::with_capacity(40 + stride * h as usize);
        for v in [40u32, w, h] {
            dib.extend_from_slice(&v.to_le_bytes());
        }
        dib.extend_from_slice(&1u16.to_le_bytes()); // planes
        dib.extend_from_slice(&24u16.to_le_bytes()); // bits
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib.extend_from_slice(&((stride * h as usize) as u32).to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]); // resolution, palette
        for y in (0..h as usize).rev() {
            let row = &rgba[y * w as usize * 4..(y + 1) * w as usize * 4];
            let start = dib.len();
            for px in row.chunks_exact(4) {
                dib.extend_from_slice(&[px[2], px[1], px[0]]);
            }
            dib.resize(start + stride, 0);
        }
        dib
    }

    #[cfg(test)]
    #[test]
    fn dib_is_a_bitmap() {
        // 3x2: red, green, blue / white, black, grey. Written as a .bmp when BJ_DIB_OUT is set.
        let px = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255, 128, 128, 128, 255];
        let d = dib(&px, 3, 2);
        assert_eq!(d.len(), 40 + 12 * 2);
        assert_eq!(&d[40..43], &[255, 255, 255]); // bottom row first, BGR
        assert_eq!(&d[52..55], &[0, 0, 255]); // top-left red
        if let Ok(out) = std::env::var("BJ_DIB_OUT") {
            let (rgba, w, h) = {
                let f = std::env::var("BJ_DIB_RGBA").unwrap();
                let b = std::fs::read(&f).unwrap();
                let w = u32::from_le_bytes(b[0..4].try_into().unwrap());
                let h = u32::from_le_bytes(b[4..8].try_into().unwrap());
                (b[8..].to_vec(), w, h)
            };
            let d = dib(&rgba, w, h);
            let mut f = b"BM".to_vec();
            f.extend_from_slice(&(14 + d.len() as u32).to_le_bytes());
            f.extend_from_slice(&[0; 4]);
            f.extend_from_slice(&54u32.to_le_bytes());
            f.extend_from_slice(&d);
            std::fs::write(out, f).unwrap();
        }
    }

    /// Paste a picture with ctrl+v, then put the user's clipboard back.
    pub fn paste_image(rgba: &[u8], w: u32, h: u32, keys: impl FnMut(&str) -> Result<()>) -> Result<()> {
        if rgba.len() != (w * h * 4) as usize {
            bail!("bad picture size");
        }
        let start = std::time::Instant::now();
        paste_with(|| put_dib(rgba, w, h), keys, move || Some(start.elapsed() >= Duration::from_millis(900)))
            .map_err(|e| anyhow!("{}", e.to_string().replace("pasted text", "pasted picture")))
    }

    pub fn paste_text(text: &str, keys: impl FnMut(&str) -> Result<()>, landed: impl Fn() -> Option<bool>) -> Result<()> {
        let units: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().collect();
        paste_with(|| put(&units), keys, landed)
    }

    fn paste_with(put_new: impl FnOnce() -> Result<()>, mut keys: impl FnMut(&str) -> Result<()>, landed: impl Fn() -> Option<bool>) -> Result<()> {
        let saved = {
            let _o = Open::new()?;
            save_all()?
        };
        {
            let _o = Open::new()?;
            put_new()?;
        }
        let seq = unsafe { GetClipboardSequenceNumber() };
        keys("ctrl+v")?;
        // The target reads the clipboard when it handles ctrl+v, which a busy app may do late.
        // Restore only once the field changed (up to 2 s), or after a fixed delay if it can't be read.
        let t0 = std::time::Instant::now();
        let mut ok = false;
        loop {
            std::thread::sleep(Duration::from_millis(25));
            match landed() {
                Some(true) => {
                    ok = true;
                    std::thread::sleep(Duration::from_millis(50));
                    break;
                }
                None if t0.elapsed() >= Duration::from_millis(350) => {
                    ok = true;
                    break;
                }
                _ if t0.elapsed() >= Duration::from_millis(2000) => break,
                _ => {}
            }
        }
        let _o = Open::new()?;
        if unsafe { GetClipboardSequenceNumber() } == seq {
            restore_all(&saved)?;
        }
        if !ok {
            bail!("pasted text did not appear in the field");
        }
        Ok(())
    }
}

pub mod kill {
    //! Kill switch (review C8): a low-level keyboard hook on its own thread. A *real* Esc press
    //! (any key-down whose dwExtraInfo is not our injection tag) sets a flag that `send` checks
    //! before every injected batch. Our own injected Esc carries the tag and is ignored.
    use super::INJECT_TAG;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Once;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use windows::Win32::UI::WindowsAndMessaging::*;

    static KILL: AtomicBool = AtomicBool::new(false);
    /// Stop a run when the user physically types or clicks outside bungeejump ("you took over").
    static TAKEOVER: AtomicBool = AtomicBool::new(false);
    /// Ignore takeover input for now (bungeejump is asking the user something).
    static HOLD: AtomicBool = AtomicBool::new(false);
    /// Why the last kill happened: 0 none, 1 Esc, 2 requested (voice/button), 3 user took over.
    static REASON: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    /// A run is in progress (set by `arm`, cleared by `disarm`): only then does Esc mean "stop".
    static ARMED: AtomicBool = AtomicBool::new(false);
    static KILL_AT_NS: AtomicU64 = AtomicU64::new(0);
    static LAST_INJECT_NS: AtomicU64 = AtomicU64::new(0);
    static INSTALL: Once = Once::new();

    /// Wall-clock nanoseconds since the Unix epoch (precise), comparable across processes.
    pub fn now_ns() -> u64 {
        let ft = unsafe { GetSystemTimePreciseAsFileTime() };
        let t = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64; // 100 ns since 1601
        (t - 116_444_736_000_000_000) * 100
    }

    fn fire(reason: u8) {
        if !KILL.load(Ordering::SeqCst) {
            KILL_AT_NS.store(now_ns(), Ordering::SeqCst);
            REASON.store(reason, Ordering::SeqCst);
            KILL.store(true, Ordering::SeqCst);
        }
    }

    /// Process id of a window (0 if none).
    unsafe fn pid_of(h: windows::Win32::Foundation::HWND) -> u32 {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        pid
    }

    fn takeover_live() -> bool {
        ARMED.load(Ordering::SeqCst) && TAKEOVER.load(Ordering::SeqCst) && !HOLD.load(Ordering::SeqCst)
    }

    unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            let k = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let m = wparam.0 as u32;
            let physical = k.dwExtraInfo != INJECT_TAG && (k.flags.0 & LLKHF_INJECTED.0) == 0;
            // The talk key (hold to talk, double-press for hands-free) is bungeejump's, not the app's.
            if physical && super::talk::on_key(k.vkCode, matches!(m, WM_KEYDOWN | WM_SYSKEYDOWN)) {
                return LRESULT(1);
            }
        }
        if code == HC_ACTION as i32 && (wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN) {
            let k = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let ours = k.dwExtraInfo == INJECT_TAG;
            if k.vkCode == VK_ESCAPE.0 as u32 && !ours && ARMED.load(Ordering::SeqCst) {
                fire(1);
                // The Esc was meant for bungeejump: keep it from also closing a dialog in the app.
                return LRESULT(1);
            }
            let physical = !ours && (k.flags.0 & LLKHF_INJECTED.0) == 0;
            if physical && takeover_live() && pid_of(GetForegroundWindow()) != std::process::id() {
                fire(3);
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let m = wparam.0 as u32;
        if code == HC_ACTION as i32 && matches!(m, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL) && takeover_live() {
            let k = &*(lparam.0 as *const MSLLHOOKSTRUCT);
            let physical = k.dwExtraInfo != INJECT_TAG && (k.flags & LLMHF_INJECTED) == 0;
            // Clicks on bungeejump's own window (Stop, Yes/No) are not a takeover.
            if physical && pid_of(GetAncestor(WindowFromPoint(k.pt), GA_ROOT)) != std::process::id() {
                fire(3);
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    pub fn install() {
        INSTALL.call_once(|| {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("bj-kill-hook".into())
                .spawn(move || unsafe {
                    let hmod = GetModuleHandleW(None).ok();
                    let h = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), hmod.map(|m| m.into()), 0);
                    let _ = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), hmod.map(|m| m.into()), 0);
                    let _ = tx.send(h.is_ok());
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                })
                .ok();
            if !rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap_or(false) {
                eprintln!("[warning: kill-switch hook not installed; Esc will not stop runs]");
            }
        });
    }

    pub fn requested() -> bool {
        KILL.load(Ordering::SeqCst)
    }

    /// Clear the flag at the start of a run.
    pub fn arm() {
        KILL.store(false, Ordering::SeqCst);
        REASON.store(0, Ordering::SeqCst);
        KILL_AT_NS.store(0, Ordering::SeqCst);
        ARMED.store(true, Ordering::SeqCst);
    }

    pub fn disarm() {
        ARMED.store(false, Ordering::SeqCst);
    }

    /// Stop the current run from outside the keyboard (the voice command "stop").
    pub fn request() {
        if ARMED.load(Ordering::SeqCst) {
            fire(2);
        }
    }

    /// Stop runs when the user types or clicks outside bungeejump (default off; the app turns it on).
    pub fn set_takeover(on: bool) {
        TAKEOVER.store(on, Ordering::SeqCst);
        if on {
            install();
        }
    }

    /// While set, user input does not count as a takeover (e.g. while a question is on screen).
    pub fn hold(on: bool) {
        HOLD.store(on, Ordering::SeqCst);
    }

    /// Why the last run was stopped: "esc", "request", "takeover" or "".
    pub fn reason() -> &'static str {
        match REASON.load(Ordering::SeqCst) {
            1 => "esc",
            2 => "request",
            3 => "takeover",
            _ => "",
        }
    }

    pub fn armed() -> bool {
        ARMED.load(Ordering::SeqCst)
    }

    pub fn note_injected() {
        LAST_INJECT_NS.store(now_ns(), Ordering::SeqCst);
    }

    /// (time the real Esc was seen, time of the last injected batch), both in Unix ns.
    pub fn stats() -> Option<(u64, u64)> {
        let k = KILL_AT_NS.load(Ordering::SeqCst);
        (k != 0).then(|| (k, LAST_INJECT_NS.load(Ordering::SeqCst)))
    }
}

pub mod talk {
    //! The talk key: a key the user picks (Caps Lock by default) that bungeejump takes over. Holding
    //! it listens, a double press turns hands-free listening on or off. Watched by the kill-switch
    //! keyboard hook; the key's own action (caps, AltGr menus...) is swallowed while it is the talk key.
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::Mutex;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum TalkEvent {
        Down,
        Up,
        /// The key pressed while capturing (see [`capture`]); 0 when Esc cancelled it.
        Captured(u32),
    }

    static KEY: AtomicU32 = AtomicU32::new(0);
    static DOWN: AtomicBool = AtomicBool::new(false);
    static CAPTURE: AtomicBool = AtomicBool::new(false);
    /// The key captured last: its key-up is swallowed too.
    static SWALLOW_UP: AtomicU32 = AtomicU32::new(0);
    static SUBS: Mutex<Vec<Sender<TalkEvent>>> = Mutex::new(Vec::new());

    fn emit(e: TalkEvent) {
        SUBS.lock().unwrap().retain(|tx| tx.send(e).is_ok());
    }

    /// Called by the keyboard hook for every physical key event. True: swallow it.
    pub(super) fn on_key(vk: u32, down: bool) -> bool {
        if CAPTURE.load(Ordering::SeqCst) && down {
            CAPTURE.store(false, Ordering::SeqCst);
            let v = if vk == VK_ESCAPE.0 as u32 { 0 } else { vk };
            SWALLOW_UP.store(vk, Ordering::SeqCst);
            emit(TalkEvent::Captured(v));
            return true;
        }
        if !down && SWALLOW_UP.load(Ordering::SeqCst) == vk {
            SWALLOW_UP.store(0, Ordering::SeqCst);
            return true;
        }
        let key = KEY.load(Ordering::SeqCst);
        if key == 0 || vk != key {
            return false;
        }
        // Shift+Caps Lock still toggles caps.
        if vk == VK_CAPITAL.0 as u32 && !DOWN.load(Ordering::SeqCst) && unsafe { GetAsyncKeyState(VK_SHIFT.0 as i32) } < 0 {
            return false;
        }
        // Key repeat sends more key-downs while held: report the change only.
        if DOWN.swap(down, Ordering::SeqCst) != down {
            emit(if down { TalkEvent::Down } else { TalkEvent::Up });
        }
        true
    }

    /// Use this key (a Windows virtual-key code; 0 turns the talk key off).
    pub fn set_key(vk: u32) {
        KEY.store(vk, Ordering::SeqCst);
        if DOWN.swap(false, Ordering::SeqCst) {
            emit(TalkEvent::Up);
        }
        if vk != 0 {
            super::kill::install();
        }
    }

    pub fn key() -> u32 {
        KEY.load(Ordering::SeqCst)
    }

    pub fn subscribe(tx: Sender<TalkEvent>) {
        SUBS.lock().unwrap().push(tx);
    }

    /// Report the next key pressed as [`TalkEvent::Captured`] (and keep it from the app).
    pub fn capture() {
        super::kill::install();
        CAPTURE.store(true, Ordering::SeqCst);
    }

    pub fn cancel_capture() {
        CAPTURE.store(false, Ordering::SeqCst);
    }

    pub fn supported() -> bool {
        true
    }

    /// The key's name as printed on the keyboard ("Caps Lock", "Right Alt", "F8").
    pub fn key_name(vk: u32) -> String {
        let fixed = match VIRTUAL_KEY(vk as u16) {
            VK_CAPITAL => "Caps Lock",
            VK_RMENU => "Right Alt",
            VK_LMENU => "Left Alt",
            VK_RCONTROL => "Right Ctrl",
            VK_LCONTROL => "Left Ctrl",
            VK_RSHIFT => "Right Shift",
            VK_LSHIFT => "Left Shift",
            VK_RWIN => "Right Windows",
            VK_LWIN => "Windows",
            VK_APPS => "Menu",
            VK_SCROLL => "Scroll Lock",
            VK_PAUSE => "Pause",
            VK_INSERT => "Insert",
            VK_SPACE => "Space",
            VK_TAB => "Tab",
            VK_BACK => "Backspace",
            VK_RETURN => "Enter",
            VK_XBUTTON1 => "Mouse 4",
            _ => "",
        };
        if !fixed.is_empty() {
            return fixed.into();
        }
        if (VK_F1.0 as u32..=VK_F24.0 as u32).contains(&vk) {
            return format!("F{}", vk - VK_F1.0 as u32 + 1);
        }
        unsafe {
            let sc = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
            let mut buf = [0u16; 64];
            let n = GetKeyNameTextW((sc << 16) as i32, &mut buf);
            if n > 0 {
                return String::from_utf16_lossy(&buf[..n as usize]);
            }
        }
        format!("Key {vk}")
    }

    /// Caps Lock: the default talk key.
    pub const DEFAULT_KEY: u32 = 0x14;

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn talk_key_reports_presses_and_captures() {
            KEY.store(VK_F8.0 as u32, Ordering::SeqCst);
            let (tx, rx) = std::sync::mpsc::channel();
            subscribe(tx);
            let f8 = VK_F8.0 as u32;
            // Key repeat: one Down for many key-downs; the key never reaches the app.
            assert!(on_key(f8, true));
            assert!(on_key(f8, true));
            assert!(on_key(f8, false));
            assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![TalkEvent::Down, TalkEvent::Up]);
            // Other keys pass through.
            assert!(!on_key(0x41, true));
            assert!(!on_key(0x41, false));
            // Picking a new key: the next key is reported and kept from the app, down and up.
            CAPTURE.store(true, Ordering::SeqCst);
            assert!(on_key(VK_RMENU.0 as u32, true));
            assert!(on_key(VK_RMENU.0 as u32, false));
            assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![TalkEvent::Captured(VK_RMENU.0 as u32)]);
            assert_eq!(key_name(VK_RMENU.0 as u32), "Right Alt");
            assert_eq!(key_name(VK_F8.0 as u32), "F8");
            KEY.store(0, Ordering::SeqCst);
        }
    }
}

mod audio {
    //! Default render endpoint volume through Core Audio (no key presses, exact levels).
    use anyhow::{anyhow, Result};
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};

    pub fn with_endpoint<T>(f: impl FnOnce(&IAudioEndpointVolume) -> windows::core::Result<T>) -> Result<T> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| anyhow!("audio: {e}"))?;
            let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).map_err(|e| anyhow!("audio: {e}"))?;
            let vol: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None).map_err(|e| anyhow!("audio: {e}"))?;
            f(&vol).map_err(|e| anyhow!("audio: {e}"))
        }
    }
}

/// A screen point in `h`'s caption bar (hit test HTCAPTION) that is not covered by another window.
fn caption_point(h: HWND) -> Option<(i32, i32)> {
    unsafe {
        let mut r = windows::Win32::Foundation::RECT::default();
        GetWindowRect(h, &mut r).ok()?;
        let width = r.right - r.left;
        if width < 80 {
            return None;
        }
        for dy in [6, 12, 20] {
            let y = r.top + dy;
            // Middle first, then out to both sides, avoiding the outer fifth (menus, caption buttons).
            for frac in [50, 40, 60, 30, 70, 25, 75] {
                let x = r.left + width * frac / 100;
                let lp = LPARAM((((y as u16 as u32) << 16) | (x as u16 as u32)) as isize);
                let hit = SendMessageW(h, WM_NCHITTEST, None, Some(lp)).0;
                if hit != HTCAPTION as isize {
                    continue;
                }
                let at = WindowFromPoint(windows::Win32::Foundation::POINT { x, y });
                if GetAncestor(at, GA_ROOT) == h {
                    return Some((x, y));
                }
            }
        }
        None
    }
}

mod shot {
    //! Window screenshot (PrintWindow with full content, so covered windows still render).
    use super::{Rect, Shot};
    use anyhow::{anyhow, bail, Result};
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

    pub fn capture(h: HWND, max_edge: u32) -> Result<Shot> {
        unsafe {
            let mut r = RECT::default();
            GetWindowRect(h, &mut r).map_err(|e| anyhow!("window rect: {e}"))?;
            let (w, ht) = (r.right - r.left, r.bottom - r.top);
            if w <= 0 || ht <= 0 {
                bail!("window has no size");
            }
            let wdc = GetDC(None);
            let mdc = CreateCompatibleDC(Some(wdc));
            let bmp = CreateCompatibleBitmap(wdc, w, ht);
            let old = SelectObject(mdc, bmp.into());
            // 2 = PW_RENDERFULLCONTENT (DirectComposition content such as browsers and UWP apps).
            let ok = PrintWindow(h, mdc, PRINT_WINDOW_FLAGS(2)).as_bool();
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -ht;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            let mut buf = vec![0u8; (w * ht * 4) as usize];
            let lines = GetDIBits(mdc, bmp, 0, ht as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
            SelectObject(mdc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mdc);
            ReleaseDC(None, wdc);
            if !ok || lines == 0 {
                bail!("the window could not be captured");
            }
            // Scale down (box filter) so the longer edge fits max_edge.
            let scale = (max_edge as f32 / w.max(ht) as f32).min(1.0);
            let (ow, oh) = (((w as f32 * scale).round() as u32).max(1), ((ht as f32 * scale).round() as u32).max(1));
            let mut rgb = vec![0u8; (ow * oh * 3) as usize];
            for oy in 0..oh {
                let y0 = (oy as f32 / scale) as i32;
                let y1 = (((oy + 1) as f32 / scale) as i32).clamp(y0 + 1, ht);
                for ox in 0..ow {
                    let x0 = (ox as f32 / scale) as i32;
                    let x1 = (((ox + 1) as f32 / scale) as i32).clamp(x0 + 1, w);
                    let (mut sr, mut sg, mut sb, mut n) = (0u32, 0u32, 0u32, 0u32);
                    // Sample at most 4x4 points of the source box.
                    let sy = ((y1 - y0) / 4).max(1);
                    let sx = ((x1 - x0) / 4).max(1);
                    let mut y = y0;
                    while y < y1 {
                        let mut x = x0;
                        while x < x1 {
                            let i = ((y * w + x) * 4) as usize;
                            sb += buf[i] as u32;
                            sg += buf[i + 1] as u32;
                            sr += buf[i + 2] as u32;
                            n += 1;
                            x += sx;
                        }
                        y += sy;
                    }
                    let o = ((oy * ow + ox) * 3) as usize;
                    rgb[o] = (sr / n) as u8;
                    rgb[o + 1] = (sg / n) as u8;
                    rgb[o + 2] = (sb / n) as u8;
                }
            }
            let mut png = Vec::new();
            {
                let mut enc = png::Encoder::new(&mut png, ow, oh);
                enc.set_color(png::ColorType::Rgb);
                enc.set_depth(png::BitDepth::Eight);
                enc.set_compression(png::Compression::Fast);
                let mut wr = enc.write_header().map_err(|e| anyhow!("png: {e}"))?;
                wr.write_image_data(&rgb).map_err(|e| anyhow!("png: {e}"))?;
            }
            Ok(Shot { png, rect: Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }, scale, width: ow, height: oh })
        }
    }
}

pub mod apps {
    //! Installed apps (Start menu: Win32 shortcuts and Store apps), from `Get-StartApps`, cached in
    //! %LOCALAPPDATA%\bungeejump\apps.json and refreshed in the background.
    use crate::App;
    use anyhow::{bail, Result};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant, SystemTime};

    struct Index {
        apps: Vec<App>,
        loading: bool,
    }

    fn index() -> &'static Mutex<Index> {
        static I: OnceLock<Mutex<Index>> = OnceLock::new();
        I.get_or_init(|| {
            let cache = cache_path();
            let apps = std::fs::read_to_string(&cache).ok().map(|t| parse(&t)).unwrap_or_default();
            let stale = std::fs::metadata(&cache)
                .and_then(|m| m.modified())
                .map(|t| SystemTime::now().duration_since(t).unwrap_or_default() > Duration::from_secs(6 * 3600))
                .unwrap_or(true);
            let m = Mutex::new(Index { apps, loading: stale });
            if stale {
                std::thread::spawn(refresh);
            }
            m
        })
    }

    fn cache_path() -> std::path::PathBuf {
        std::path::PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into())).join("bungeejump").join("apps.json")
    }

    fn parse(t: &str) -> Vec<App> {
        let v: serde_json::Value = serde_json::from_str(t.trim_start_matches('\u{feff}')).unwrap_or_default();
        let items = match v {
            serde_json::Value::Array(a) => a,
            o @ serde_json::Value::Object(_) => vec![o],
            _ => vec![],
        };
        let junk = ["uninstall", "readme", "read me", "help", "documentation", "release notes", "license", "manual", "changelog", "what's new", "support"];
        let mut out: Vec<App> = items
            .iter()
            .filter_map(|x| Some(App { name: x["Name"].as_str()?.trim().to_string(), id: x["AppID"].as_str()?.trim().to_string() }))
            .filter(|a| !a.name.is_empty() && !a.id.is_empty() && !junk.iter().any(|j| a.name.to_lowercase().contains(j)))
            .collect();
        out.dedup_by(|a, b| a.name == b.name);
        out
    }

    /// Re-read the Start menu (about 1 s) and update the cache.
    pub fn refresh() {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command",
                   "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-StartApps | Select-Object Name,AppID | ConvertTo-Json -Compress"])
            .creation_flags(0x0800_0000)
            .output();
        let mut ix = index().lock().unwrap();
        ix.loading = false;
        if let Ok(o) = out {
            let text = String::from_utf8_lossy(&o.stdout).to_string();
            let apps = parse(&text);
            if !apps.is_empty() {
                let p = cache_path();
                let _ = std::fs::create_dir_all(p.parent().unwrap());
                let _ = std::fs::write(&p, text);
                ix.apps = apps;
            }
        }
    }

    /// All installed apps; waits up to 3 s for the first index.
    pub fn all() -> Vec<App> {
        let t0 = Instant::now();
        loop {
            {
                let ix = index().lock().unwrap();
                if !ix.apps.is_empty() || !ix.loading || t0.elapsed() > Duration::from_secs(3) {
                    return ix.apps.clone();
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The installed app this name means, if the match is sure.
    pub fn find(name: &str) -> Option<App> {
        let apps = all();
        let (n, sc) = crate::names::best(name, apps.iter().map(|a| a.name.as_str()))?;
        (sc >= crate::names::SURE).then(|| apps.iter().find(|a| a.name == n).cloned()).flatten()
    }

    pub fn launch(a: &App) -> Result<()> {
        // "{6D809377-...}\\Cloudflare\\...exe": a path under a known folder, which only the Apps folder
        // can open; plain paths ("C:\\...") open directly.
        if !a.id.starts_with('{') && (a.id.contains('\\') || a.id.contains(':') && a.id.len() > 2 && a.id.as_bytes()[1] == b':') {
            shell_open(&a.id, None)
        } else {
            shell_open("explorer.exe", Some(&format!("shell:AppsFolder\\{}", a.id)))
        }
    }

    /// ShellExecute "open": resolves App Paths (chrome.exe), protocols and files like the Run dialog,
    /// and never shows an error dialog.
    pub fn shell_open(file: &str, params: Option<&str>) -> Result<()> {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let (f, p, verb) = (HSTRING::from(file), HSTRING::from(params.unwrap_or("")), HSTRING::from("open"));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(f.as_ptr()),
            lpParameters: if params.is_some() { PCWSTR(p.as_ptr()) } else { PCWSTR::null() },
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        if unsafe { ShellExecuteExW(&mut info) }.is_err() {
            bail!("cannot open {file}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod shell_tests {
    use super::*;
    #[test]
    fn windows_furniture_is_never_the_front_app() {
        let w = |class: &str, process: &str| WindowInfo { handle: 1, title: "x".into(), class: class.into(), pid: 1, process: process.into() };
        for (c, p) in [("Shell_TrayWnd", "explorer.exe"), ("Shell_SecondaryTrayWnd", "explorer.exe"), ("Progman", "explorer.exe"),
            ("WorkerW", "explorer.exe"), ("Windows.UI.Core.CoreWindow", "SearchHost.exe"), ("XamlExplorerHostIslandWindow", "explorer.exe"),
            ("Windows.UI.Core.CoreWindow", "StartMenuExperienceHost.exe"), ("x", "ShellExperienceHost.exe"), ("x", "TextInputHost.exe")] {
            assert!(WinPlatform::is_shell(&w(c, p)), "{c} {p}");
        }
        for (c, p) in [("Chrome_WidgetWin_1", "chrome.exe"), ("CabinetWClass", "explorer.exe"), ("Notepad", "notepad.exe"), ("TkTopLevel", "python.exe")] {
            assert!(!WinPlatform::is_shell(&w(c, p)), "{c} {p}");
        }
    }
}
