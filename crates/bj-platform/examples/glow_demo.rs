//! Shows the target ring and the working aura over a plain backdrop window (for checking the
//! motion and for screenshots: run with BJ_GLOW_CAPTURE=1 so the overlay can be captured).

#[cfg(windows)]
fn main() {
    use bj_platform::{overlay, Rect};
    use std::time::Duration;
    use windows::core::w;
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;

    unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if m == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(h, &mut rc);
            let bg = CreateSolidBrush(COLORREF(0x00F5F6F4));
            FillRect(dc, &rc, bg);
            let card = CreateSolidBrush(COLORREF(0x00FFFFFF));
            let btn = CreateSolidBrush(COLORREF(0x00E3E8E6));
            FillRect(dc, &RECT { left: 120, top: 120, right: 880, bottom: 560 }, card);
            for (l, t, r, b) in [(160, 160, 300, 196), (320, 160, 460, 196), (160, 240, 840, 280), (160, 300, 840, 520)] {
                FillRect(dc, &RECT { left: l, top: t, right: r, bottom: b }, btn);
            }
            let _ = DeleteObject(bg.into());
            let _ = DeleteObject(card.into());
            let _ = DeleteObject(btn.into());
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        DefWindowProcW(h, m, wp, lp)
    }

    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinst = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: hinst.into(), lpszClassName: w!("bjGlowDemo"), ..Default::default() };
        RegisterClassW(&wc);
        let h = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("bjGlowDemo"), w!("glow demo"), WS_POPUP | WS_VISIBLE, 0, 0, 1000, 640, None, None, Some(hinst.into()), None).unwrap();
        let _ = UpdateWindow(h);
        let pump = |ms: u64| {
            let end = std::time::Instant::now() + Duration::from_millis(ms);
            while std::time::Instant::now() < end {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        pump(500);
        overlay::working(true);
        overlay::target(Rect { left: 160, top: 160, right: 300, bottom: 196 }, "Compose", 1200);
        pump(1500);
        overlay::target(Rect { left: 320, top: 160, right: 460, bottom: 196 }, "Send button", 1200);
        pump(1500);
        overlay::target(Rect { left: 160, top: 240, right: 840, bottom: 280 }, "To: recipients", 1200);
        pump(1500);
        overlay::target(Rect { left: 160, top: 300, right: 840, bottom: 520 }, "Message body", 2500);
        pump(2600);
        overlay::working(false);
        pump(1200);
        let _ = DestroyWindow(h);
    }
}

#[cfg(not(windows))]
fn main() {}
