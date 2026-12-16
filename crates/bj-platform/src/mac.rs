//! macOS backend: the Accessibility API (AXUIElement) for reading and acting on apps, Quartz
//! events (CGEvent) for keyboard and mouse input, CGWindowList for windows, and a CGEventTap for
//! the kill switch and the global hotkey.
//!
//! Everything is plain `extern "C"` FFI against the system frameworks (CoreFoundation,
//! ApplicationServices, CoreGraphics) plus a few command-line tools that ship with macOS (`open`,
//! `osascript`, `screencapture`, `pbcopy`, `pbpaste`); no Objective-C runtime and no extra crates.
//!
//! Coordinates: every rectangle and point here is in global display *points* (origin at the top
//! left of the main display, y down), which is what both AX and CGEvent use. On a Retina display a
//! point is two pixels; [`Shot::scale`] is screenshot pixels per point.
//!
//! Permissions: Accessibility (System Settings → Privacy & Security → Accessibility) is required
//! for everything (AX and posting events); Screen Recording only for window titles of other apps
//! and for screenshots (the vision fallback).

#![allow(non_upper_case_globals, non_snake_case, clippy::missing_safety_doc)]

use crate::*;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

// ------------------------------------------------------------------------------------------ FFI

#[allow(dead_code)]
pub(crate) mod ffi {
    use std::ffi::{c_char, c_void};

    pub type CFTypeRef = *const c_void;
    pub type CFStringRef = *const c_void;
    pub type CFArrayRef = *const c_void;
    pub type CFDictionaryRef = *const c_void;
    pub type CFAllocatorRef = *const c_void;
    pub type CFIndex = isize;
    pub type CFTypeID = usize;
    pub type Boolean = u8;
    pub type AXUIElementRef = *const c_void;
    pub type AXValueRef = *const c_void;
    pub type AXError = i32;
    pub type CGEventRef = *mut c_void;
    pub type CGEventSourceRef = *const c_void;
    pub type CFMachPortRef = *mut c_void;
    pub type CFRunLoopRef = *mut c_void;
    pub type CFRunLoopSourceRef = *mut c_void;

    #[repr(C)]
    pub struct Opaque {
        _p: [u8; 0],
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct CGPoint {
        pub x: f64,
        pub y: f64,
    }
    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct CGSize {
        pub width: f64,
        pub height: f64,
    }
    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct CGRect {
        pub origin: CGPoint,
        pub size: CGSize,
    }

    pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;
    pub const kCFNumberSInt64Type: CFIndex = 4;
    pub const kCFNumberFloat64Type: CFIndex = 6;

    pub const kAXErrorSuccess: AXError = 0;
    pub const kAXErrorCannotComplete: AXError = -25204;
    pub const kAXValueCGPointType: u32 = 1;
    pub const kAXValueCGSizeType: u32 = 2;
    pub const kAXValueAXErrorType: u32 = 5;

    // CGEventType
    pub const kCGEventLeftMouseDown: u32 = 1;
    pub const kCGEventLeftMouseUp: u32 = 2;
    pub const kCGEventRightMouseDown: u32 = 3;
    pub const kCGEventRightMouseUp: u32 = 4;
    pub const kCGEventMouseMoved: u32 = 5;
    pub const kCGEventLeftMouseDragged: u32 = 6;
    pub const kCGEventRightMouseDragged: u32 = 7;
    pub const kCGEventKeyDown: u32 = 10;
    pub const kCGEventKeyUp: u32 = 11;
    pub const kCGEventScrollWheel: u32 = 22;
    pub const kCGEventOtherMouseDown: u32 = 25;
    pub const kCGEventOtherMouseUp: u32 = 26;
    pub const kCGEventOtherMouseDragged: u32 = 27;
    pub const kCGEventTapDisabledByTimeout: u32 = 0xFFFF_FFFE;
    pub const kCGEventTapDisabledByUserInput: u32 = 0xFFFF_FFFF;

    // CGEventField
    pub const kCGMouseEventClickState: u32 = 1;
    pub const kCGKeyboardEventAutorepeat: u32 = 8;
    pub const kCGKeyboardEventKeycode: u32 = 9;
    pub const kCGEventSourceUnixProcessID: u32 = 41;
    pub const kCGEventSourceUserData: u32 = 42;

    // CGEventFlags
    pub const kCGEventFlagMaskShift: u64 = 0x0002_0000;
    pub const kCGEventFlagMaskControl: u64 = 0x0004_0000;
    pub const kCGEventFlagMaskAlternate: u64 = 0x0008_0000;
    pub const kCGEventFlagMaskCommand: u64 = 0x0010_0000;
    pub const kCGEventFlagMaskNumericPad: u64 = 0x0020_0000;
    pub const kCGEventFlagMaskSecondaryFn: u64 = 0x0080_0000;

    pub const kCGHIDEventTap: u32 = 0;
    pub const kCGSessionEventTap: u32 = 1;
    pub const kCGHeadInsertEventTap: u32 = 0;
    pub const kCGEventTapOptionDefault: u32 = 0;
    pub const kCGScrollEventUnitLine: u32 = 1;
    pub const kCGMouseButtonLeft: u32 = 0;
    pub const kCGMouseButtonRight: u32 = 1;
    pub const kCGMouseButtonCenter: u32 = 2;

    pub const kCGWindowListOptionOnScreenOnly: u32 = 1 << 0;
    pub const kCGWindowListExcludeDesktopElements: u32 = 1 << 4;

    pub type CGEventTapCallBack = unsafe extern "C" fn(proxy: *mut c_void, ty: u32, event: CGEventRef, user_info: *mut c_void) -> CGEventRef;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        pub fn CFRelease(cf: CFTypeRef);
        pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
        pub fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
        pub fn CFStringGetTypeID() -> CFTypeID;
        pub fn CFNumberGetTypeID() -> CFTypeID;
        pub fn CFBooleanGetTypeID() -> CFTypeID;
        pub fn CFArrayGetTypeID() -> CFTypeID;
        pub fn CFStringCreateWithBytes(alloc: CFAllocatorRef, bytes: *const u8, num_bytes: CFIndex, encoding: u32, is_external: Boolean) -> CFStringRef;
        pub fn CFStringGetLength(s: CFStringRef) -> CFIndex;
        pub fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
        pub fn CFStringGetCString(s: CFStringRef, buffer: *mut c_char, size: CFIndex, encoding: u32) -> Boolean;
        pub fn CFBooleanGetValue(b: CFTypeRef) -> Boolean;
        pub fn CFNumberGetValue(n: CFTypeRef, the_type: CFIndex, value_ptr: *mut c_void) -> Boolean;
        pub fn CFNumberCreate(alloc: CFAllocatorRef, the_type: CFIndex, value_ptr: *const c_void) -> CFTypeRef;
        pub fn CFArrayGetCount(a: CFArrayRef) -> CFIndex;
        pub fn CFArrayGetValueAtIndex(a: CFArrayRef, i: CFIndex) -> *const c_void;
        pub fn CFArrayCreate(alloc: CFAllocatorRef, values: *const *const c_void, num: CFIndex, callbacks: *const Opaque) -> CFArrayRef;
        pub fn CFDictionaryGetValue(d: CFDictionaryRef, key: *const c_void) -> *const c_void;
        pub fn CFDictionaryCreate(alloc: CFAllocatorRef, keys: *const *const c_void, values: *const *const c_void, num: CFIndex,
            key_callbacks: *const Opaque, value_callbacks: *const Opaque) -> CFDictionaryRef;
        pub fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        pub fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
        pub fn CFRunLoopRun();
        pub fn CFMachPortCreateRunLoopSource(alloc: CFAllocatorRef, port: CFMachPortRef, order: CFIndex) -> CFRunLoopSourceRef;
        pub fn CFMachPortInvalidate(port: CFMachPortRef);

        pub static kCFBooleanTrue: CFTypeRef;
        pub static kCFBooleanFalse: CFTypeRef;
        pub static kCFTypeArrayCallBacks: Opaque;
        pub static kCFTypeDictionaryKeyCallBacks: Opaque;
        pub static kCFTypeDictionaryValueCallBacks: Opaque;
        pub static kCFRunLoopCommonModes: CFStringRef;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        pub fn AXIsProcessTrusted() -> Boolean;
        pub fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> Boolean;
        pub static kAXTrustedCheckOptionPrompt: CFStringRef;
        pub fn AXUIElementGetTypeID() -> CFTypeID;
        pub fn AXUIElementCreateSystemWide() -> AXUIElementRef;
        pub fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
        pub fn AXUIElementCopyAttributeValue(el: AXUIElementRef, attribute: CFStringRef, value: *mut CFTypeRef) -> AXError;
        pub fn AXUIElementCopyMultipleAttributeValues(el: AXUIElementRef, attributes: CFArrayRef, options: u32, values: *mut CFArrayRef) -> AXError;
        pub fn AXUIElementSetAttributeValue(el: AXUIElementRef, attribute: CFStringRef, value: CFTypeRef) -> AXError;
        pub fn AXUIElementIsAttributeSettable(el: AXUIElementRef, attribute: CFStringRef, settable: *mut Boolean) -> AXError;
        pub fn AXUIElementCopyActionNames(el: AXUIElementRef, names: *mut CFArrayRef) -> AXError;
        pub fn AXUIElementPerformAction(el: AXUIElementRef, action: CFStringRef) -> AXError;
        pub fn AXUIElementGetPid(el: AXUIElementRef, pid: *mut i32) -> AXError;
        pub fn AXUIElementSetMessagingTimeout(el: AXUIElementRef, seconds: f32) -> AXError;
        pub fn AXValueGetTypeID() -> CFTypeID;
        pub fn AXValueGetType(v: AXValueRef) -> u32;
        pub fn AXValueGetValue(v: AXValueRef, the_type: u32, value_ptr: *mut c_void) -> Boolean;
        pub fn AXValueCreate(the_type: u32, value_ptr: *const c_void) -> AXValueRef;
        /// Private but long-stable (used by every macOS window manager): the CGWindowID of an AX window.
        pub fn _AXUIElementGetWindow(el: AXUIElementRef, wid: *mut u32) -> AXError;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        pub fn CGEventCreateKeyboardEvent(source: CGEventSourceRef, keycode: u16, key_down: bool) -> CGEventRef;
        pub fn CGEventKeyboardSetUnicodeString(e: CGEventRef, length: usize, s: *const u16);
        pub fn CGEventCreateMouseEvent(source: CGEventSourceRef, ty: u32, pos: CGPoint, button: u32) -> CGEventRef;
        pub fn CGEventCreateScrollWheelEvent2(source: CGEventSourceRef, units: u32, wheel_count: u32, wheel1: i32, wheel2: i32, wheel3: i32) -> CGEventRef;
        pub fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
        pub fn CGEventSetFlags(e: CGEventRef, flags: u64);
        pub fn CGEventGetFlags(e: CGEventRef) -> u64;
        pub fn CGEventGetLocation(e: CGEventRef) -> CGPoint;
        pub fn CGEventSetIntegerValueField(e: CGEventRef, field: u32, value: i64);
        pub fn CGEventGetIntegerValueField(e: CGEventRef, field: u32) -> i64;
        pub fn CGEventPost(tap: u32, e: CGEventRef);
        pub fn CGEventTapCreate(tap: u32, place: u32, options: u32, mask: u64, callback: CGEventTapCallBack, user_info: *mut c_void) -> CFMachPortRef;
        pub fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
        pub fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
        pub fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect) -> bool;
        pub fn CGPreflightScreenCaptureAccess() -> bool;
        pub fn CGRequestScreenCaptureAccess() -> bool;
        pub fn CGGetDisplaysWithPoint(point: CGPoint, max: u32, displays: *mut u32, count: *mut u32) -> i32;
        pub fn CGDisplayBounds(display: u32) -> CGRect;
        pub fn CGMainDisplayID() -> u32;

        pub static kCGWindowNumber: CFStringRef;
        pub static kCGWindowOwnerPID: CFStringRef;
        pub static kCGWindowOwnerName: CFStringRef;
        pub static kCGWindowName: CFStringRef;
        pub static kCGWindowLayer: CFStringRef;
        pub static kCGWindowBounds: CFStringRef;
        pub static kCGWindowAlpha: CFStringRef;
    }

    extern "C" {
        /// libproc (part of libSystem).
        pub fn proc_pidpath(pid: i32, buffer: *mut c_void, size: u32) -> i32;
    }
}

use ffi::*;

// ------------------------------------------------------------------------------ CF helpers

/// An owned (+1) Core Foundation reference, released on drop.
pub(crate) struct Cf(CFTypeRef);

// SAFETY: CF and AXUIElement objects are reference counted with atomic operations and may be
// used and released from any thread.
unsafe impl Send for Cf {}

impl Cf {
    /// Take ownership of a +1 reference (a Create/Copy result); None when null.
    fn own(p: CFTypeRef) -> Option<Cf> {
        (!p.is_null()).then_some(Cf(p))
    }
    /// Retain a borrowed (+0) reference.
    fn retain(p: CFTypeRef) -> Option<Cf> {
        (!p.is_null()).then(|| Cf(unsafe { CFRetain(p) }))
    }
    fn ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Clone for Cf {
    fn clone(&self) -> Self {
        Cf(unsafe { CFRetain(self.0) })
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

fn cfstring(s: &str) -> Cf {
    unsafe { Cf(CFStringCreateWithBytes(std::ptr::null(), s.as_ptr(), s.len() as CFIndex, kCFStringEncodingUTF8, 0)) }
}

/// Interned CFString for an attribute or action name (AX names are #defines, not symbols).
fn key(name: &'static str) -> CFStringRef {
    use std::sync::{Mutex, OnceLock};
    static KEYS: OnceLock<Mutex<HashMap<&'static str, usize>>> = OnceLock::new();
    let mut m = KEYS.get_or_init(Default::default).lock().unwrap();
    *m.entry(name).or_insert_with(|| {
        let s = cfstring(name);
        let p = s.0 as usize;
        std::mem::forget(s); // interned for the life of the process
        p
    }) as CFStringRef
}

fn cf_to_string(v: CFTypeRef) -> Option<String> {
    unsafe {
        if v.is_null() || CFGetTypeID(v) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(v);
        let cap = CFStringGetMaximumSizeForEncoding(len, kCFStringEncodingUTF8) + 1;
        let mut buf = vec![0u8; cap.max(1) as usize];
        if CFStringGetCString(v, buf.as_mut_ptr() as *mut _, cap, kCFStringEncodingUTF8) == 0 {
            return None;
        }
        let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        buf.truncate(n);
        Some(String::from_utf8_lossy(&buf).into_owned())
    }
}

fn cf_to_f64(v: CFTypeRef) -> Option<f64> {
    unsafe {
        if v.is_null() {
            return None;
        }
        let t = CFGetTypeID(v);
        if t == CFBooleanGetTypeID() {
            return Some(if CFBooleanGetValue(v) != 0 { 1.0 } else { 0.0 });
        }
        if t != CFNumberGetTypeID() {
            return None;
        }
        let mut x = 0f64;
        (CFNumberGetValue(v, kCFNumberFloat64Type, &mut x as *mut f64 as *mut c_void) != 0).then_some(x)
    }
}

fn cf_to_bool(v: CFTypeRef) -> Option<bool> {
    cf_to_f64(v).map(|x| x != 0.0)
}

fn cf_bool(b: bool) -> CFTypeRef {
    unsafe { if b { kCFBooleanTrue } else { kCFBooleanFalse } }
}

/// Borrowed elements of a CFArray, each retained.
fn cf_array(a: CFArrayRef) -> Vec<Cf> {
    unsafe {
        if a.is_null() || CFGetTypeID(a) != CFArrayGetTypeID() {
            return vec![];
        }
        (0..CFArrayGetCount(a)).filter_map(|i| Cf::retain(CFArrayGetValueAtIndex(a, i))).collect()
    }
}

fn dict_get(d: CFDictionaryRef, k: CFStringRef) -> CFTypeRef {
    unsafe { CFDictionaryGetValue(d, k) }
}

// ------------------------------------------------------------------------------ AX helpers

fn is_ax_error_value(v: CFTypeRef) -> bool {
    unsafe { !v.is_null() && CFGetTypeID(v) == AXValueGetTypeID() && AXValueGetType(v) == kAXValueAXErrorType }
}

fn attr(el: &Cf, name: &'static str) -> Option<Cf> {
    let mut v: CFTypeRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el.ptr(), key(name), &mut v) };
    if err != kAXErrorSuccess {
        return None;
    }
    Cf::own(v)
}

fn attr_string(el: &Cf, name: &'static str) -> Option<String> {
    attr(el, name).and_then(|v| cf_to_string(v.ptr()))
}

fn attr_bool(el: &Cf, name: &'static str) -> Option<bool> {
    attr(el, name).and_then(|v| cf_to_bool(v.ptr()))
}

fn attr_elements(el: &Cf, name: &'static str) -> Vec<Cf> {
    attr(el, name).map(|v| cf_array(v.ptr())).unwrap_or_default()
}

fn ax_point(v: CFTypeRef) -> Option<CGPoint> {
    unsafe {
        if v.is_null() || CFGetTypeID(v) != AXValueGetTypeID() || AXValueGetType(v) != kAXValueCGPointType {
            return None;
        }
        let mut p = CGPoint::default();
        (AXValueGetValue(v, kAXValueCGPointType, &mut p as *mut _ as *mut c_void) != 0).then_some(p)
    }
}

fn ax_size(v: CFTypeRef) -> Option<CGSize> {
    unsafe {
        if v.is_null() || CFGetTypeID(v) != AXValueGetTypeID() || AXValueGetType(v) != kAXValueCGSizeType {
            return None;
        }
        let mut s = CGSize::default();
        (AXValueGetValue(v, kAXValueCGSizeType, &mut s as *mut _ as *mut c_void) != 0).then_some(s)
    }
}

fn frame_of(el: &Cf) -> Option<Rect> {
    let p = attr(el, "AXPosition").and_then(|v| ax_point(v.ptr()))?;
    let s = attr(el, "AXSize").and_then(|v| ax_size(v.ptr()))?;
    Some(to_rect(p, s))
}

fn to_rect(p: CGPoint, s: CGSize) -> Rect {
    Rect {
        left: p.x.round() as i32,
        top: p.y.round() as i32,
        right: (p.x + s.width).round() as i32,
        bottom: (p.y + s.height).round() as i32,
    }
}

fn set_attr(el: &Cf, name: &'static str, value: CFTypeRef) -> bool {
    unsafe { AXUIElementSetAttributeValue(el.ptr(), key(name), value) == kAXErrorSuccess }
}

fn settable(el: &Cf, name: &'static str) -> bool {
    let mut b: Boolean = 0;
    unsafe { AXUIElementIsAttributeSettable(el.ptr(), key(name), &mut b) == kAXErrorSuccess && b != 0 }
}

fn actions(el: &Cf) -> Vec<String> {
    let mut a: CFArrayRef = std::ptr::null();
    if unsafe { AXUIElementCopyActionNames(el.ptr(), &mut a) } != kAXErrorSuccess {
        return vec![];
    }
    let a = Cf::own(a);
    a.map(|a| cf_array(a.ptr()).iter().filter_map(|s| cf_to_string(s.ptr())).collect()).unwrap_or_default()
}

fn perform_action(el: &Cf, name: &'static str) -> AXError {
    unsafe { AXUIElementPerformAction(el.ptr(), key(name)) }
}

fn pid_of(el: &Cf) -> i32 {
    let mut pid = 0;
    unsafe {
        AXUIElementGetPid(el.ptr(), &mut pid);
    }
    pid
}

fn window_id(el: &Cf) -> Option<u32> {
    let mut wid = 0u32;
    (unsafe { _AXUIElementGetWindow(el.ptr(), &mut wid) } == kAXErrorSuccess && wid != 0).then_some(wid)
}

fn system_wide() -> Cf {
    Cf(unsafe { AXUIElementCreateSystemWide() })
}

fn app_element(pid: u32) -> Cf {
    Cf(unsafe { AXUIElementCreateApplication(pid as i32) })
}

/// Is this process trusted for Accessibility? With `prompt`, macOS shows its "allow" dialog once.
pub fn trusted(prompt: bool) -> bool {
    unsafe {
        if !prompt {
            return AXIsProcessTrusted() != 0;
        }
        let keys = [kAXTrustedCheckOptionPrompt as *const c_void];
        let values = [kCFBooleanTrue as *const c_void];
        let d = CFDictionaryCreate(std::ptr::null(), keys.as_ptr(), values.as_ptr(), 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
        let r = AXIsProcessTrustedWithOptions(d);
        if !d.is_null() {
            CFRelease(d);
        }
        r != 0
    }
}

/// Screen Recording permission (needed for screenshots and for other apps' window titles).
pub fn screen_capture_allowed() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Ask macOS to show the Screen Recording prompt (once per app; afterwards the user must use System Settings).
pub fn request_screen_capture() -> bool {
    unsafe { CGRequestScreenCaptureAccess() }
}

/// The attribute values read for every node in one round trip.
const NODE_ATTRS: [&str; 13] = [
    "AXRole", "AXSubrole", "AXTitle", "AXDescription", "AXValue", "AXEnabled", "AXPosition", "AXSize",
    "AXIdentifier", "AXChildren", "AXTitleUIElement", "AXPlaceholderValue", "AXDOMIdentifier",
];

fn node_attr_array() -> CFArrayRef {
    use std::sync::OnceLock;
    static A: OnceLock<usize> = OnceLock::new();
    *A.get_or_init(|| {
        let keys: Vec<*const c_void> = NODE_ATTRS.iter().map(|n| key(n)).collect();
        unsafe { CFArrayCreate(std::ptr::null(), keys.as_ptr(), keys.len() as CFIndex, &kCFTypeArrayCallBacks) as usize }
    }) as CFArrayRef
}

/// Raw attributes of one element.
struct Raw {
    role: String,
    subrole: String,
    title: String,
    desc: String,
    value: Option<Cf>,
    enabled: bool,
    rect: Rect,
    identifier: String,
    children: Vec<Cf>,
    title_el: Option<Cf>,
    placeholder: String,
}

fn read_raw(el: &Cf) -> Option<Raw> {
    let mut out: CFArrayRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyMultipleAttributeValues(el.ptr(), node_attr_array(), 0, &mut out) };
    let vals: Vec<Option<Cf>> = match if err == kAXErrorSuccess { Cf::own(out) } else { None } {
        Some(arr) => (0..NODE_ATTRS.len())
            .map(|i| unsafe {
                if (i as CFIndex) >= CFArrayGetCount(arr.ptr()) {
                    return None;
                }
                let v = CFArrayGetValueAtIndex(arr.ptr(), i as CFIndex);
                if v.is_null() || is_ax_error_value(v) {
                    None
                } else {
                    Cf::retain(v)
                }
            })
            .collect(),
        // Some apps answer single attributes but not the batch call: ask one at a time.
        None => NODE_ATTRS.iter().map(|n| attr(el, n)).collect(),
    };
    let s = |i: usize| vals[i].as_ref().and_then(|v| cf_to_string(v.ptr())).unwrap_or_default();
    let role = s(0);
    if role.is_empty() {
        return None; // dead element
    }
    let pos = vals[6].as_ref().and_then(|v| ax_point(v.ptr()));
    let size = vals[7].as_ref().and_then(|v| ax_size(v.ptr()));
    let rect = match (pos, size) {
        (Some(p), Some(sz)) => to_rect(p, sz),
        _ => Rect::default(),
    };
    let mut identifier = s(8);
    if identifier.is_empty() {
        identifier = s(12);
    }
    Some(Raw {
        subrole: s(1),
        title: s(2),
        desc: s(3),
        value: vals[4].clone(),
        enabled: vals[5].as_ref().and_then(|v| cf_to_bool(v.ptr())).unwrap_or(true),
        rect,
        identifier,
        children: vals[9].as_ref().map(|v| cf_array(v.ptr())).unwrap_or_default(),
        title_el: vals[10].clone(),
        placeholder: s(11),
        role,
    })
}

/// Neutral (UIA-style, lower case) role for an AX role.
pub fn role_name(role: &str, subrole: &str, parent_role: &str, rect: &Rect) -> String {
    let r = match role {
        "AXButton" => "button",
        "AXMenuButton" => "button",
        "AXPopUpButton" | "AXComboBox" => "combobox",
        "AXCheckBox" => "checkbox",
        "AXSwitch" | "AXToggle" => "checkbox",
        "AXRadioButton" if parent_role == "AXTabGroup" => "tabitem",
        "AXRadioButton" => "radiobutton",
        "AXTextField" | "AXSearchField" => "edit",
        // Multi-line text is user content (like Notepad's document): its text never goes to the model.
        "AXTextArea" => {
            if rect.bottom - rect.top >= 60 || rect.is_empty() {
                "document"
            } else {
                "edit"
            }
        }
        "AXWebArea" => "document",
        "AXStaticText" => "text",
        "AXLink" => "hyperlink",
        "AXImage" => "image",
        "AXMenuBar" => "menubar",
        "AXMenuBarItem" | "AXMenuItem" => "menuitem",
        "AXMenu" => "menu",
        "AXList" => "list",
        "AXTable" | "AXGrid" => "table",
        "AXOutline" | "AXBrowser" => "tree",
        "AXRow" if parent_role == "AXOutline" => "treeitem",
        "AXRow" => "listitem",
        "AXCell" => "dataitem",
        "AXColumn" => "header",
        "AXTabGroup" => "tab",
        "AXWindow" | "AXSheet" | "AXDrawer" => "window",
        "AXGroup" | "AXRadioGroup" | "AXSplitGroup" | "AXLayoutArea" | "AXLayoutItem" => "group",
        "AXScrollArea" | "AXSplitter" => "pane",
        "AXScrollBar" => "scrollbar",
        "AXSlider" => "slider",
        "AXIncrementor" | "AXStepper" => "spinner",
        "AXProgressIndicator" | "AXBusyIndicator" | "AXLevelIndicator" | "AXRelevanceIndicator" => "progressbar",
        "AXToolbar" => "toolbar",
        "AXDisclosureTriangle" => "button",
        "AXColorWell" => "button",
        "AXDateField" | "AXTimeField" => "edit",
        "AXHeading" => "text",
        "AXPopover" => "window",
        "AXValueIndicator" => "thumb",
        "AXUnknown" => "custom",
        other => {
            // AXFoo -> "foo"
            return other.trim_start_matches("AX").to_lowercase();
        }
    };
    let _ = subrole;
    r.to_string()
}

/// Roles that only wrap other elements: not listed when they have no name, but walked.
fn wrapper(role: &str) -> bool {
    matches!(role, "AXGroup" | "AXUnknown" | "AXSplitGroup" | "AXScrollArea" | "AXLayoutArea" | "AXLayoutItem" | "AXRadioGroup")
}

/// Max children read from one container (huge lists and tables are capped; FindInList scrolls).
const MAX_CHILDREN: usize = 400;

/// One element seen by a walk.
struct Seen {
    el: Cf,
    node: Node,
    secure: bool,
}

struct WalkLimits {
    max_nodes: usize,
    max_depth: u16,
    budget: Duration,
}

const SNAPSHOT_LIMITS: WalkLimits = WalkLimits { max_nodes: 2500, max_depth: 40, budget: Duration::from_millis(2500) };
const QUERY_LIMITS: WalkLimits = WalkLimits { max_nodes: 4000, max_depth: 40, budget: Duration::from_millis(2000) };

fn value_text(v: &Option<Cf>) -> Option<String> {
    let v = v.as_ref()?;
    if let Some(s) = cf_to_string(v.ptr()) {
        return Some(s);
    }
    let x = cf_to_f64(v.ptr())?;
    Some(if x.fract() == 0.0 { format!("{}", x as i64) } else { format!("{x:.2}") })
}

/// Depth-first walk of `root`'s subtree, in reading order. `clip` marks nodes outside it offscreen.
/// `trust_menus`: elements of the menu bar count as on screen (closed menus have no frames but
/// their items can still be pressed).
fn walk(root: &Cf, limits: &WalkLimits, clip: Option<Rect>, trust_menus: bool) -> Vec<Seen> {
    let t0 = Instant::now();
    let mut out: Vec<Seen> = vec![];
    // (element, depth, parent role)
    let mut stack: Vec<(Cf, u16, String)> = vec![(root.clone(), 0, String::new())];
    while let Some((el, depth, parent_role)) = stack.pop() {
        if out.len() >= limits.max_nodes || t0.elapsed() > limits.budget {
            break;
        }
        let Some(raw) = read_raw(&el) else { continue };
        let secure = raw.subrole == "AXSecureTextField";
        let role = role_name(&raw.role, &raw.subrole, &parent_role, &raw.rect);
        let mut name = if !raw.title.is_empty() { raw.title.clone() } else { raw.desc.clone() };
        let mut value: Option<String> = None;
        if raw.role == "AXStaticText" || raw.role == "AXHeading" {
            if name.is_empty() {
                name = value_text(&raw.value).unwrap_or_default();
            }
        } else if !secure && !matches!(raw.role.as_str(), "AXCheckBox" | "AXRadioButton" | "AXSwitch" | "AXToggle" | "AXMenuItem" | "AXMenuBarItem" | "AXButton" | "AXDisclosureTriangle" | "AXRow" | "AXOutline" | "AXTable" | "AXList" | "AXScrollBar" | "AXValueIndicator" | "AXSplitter") {
            value = value_text(&raw.value).filter(|v| !v.is_empty());
        }
        if name.is_empty() {
            if let Some(t) = &raw.title_el {
                name = attr_string(t, "AXValue").or_else(|| attr_string(t, "AXTitle")).unwrap_or_default();
            }
        }
        if name.is_empty() && matches!(role.as_str(), "edit" | "combobox") {
            name = raw.placeholder.clone();
        }
        let toggled = if matches!(raw.role.as_str(), "AXCheckBox" | "AXRadioButton" | "AXSwitch" | "AXToggle") && role != "tabitem" {
            raw.value.as_ref().and_then(|v| cf_to_f64(v.ptr())).and_then(|x| match x as i64 {
                0 => Some(false),
                1 => Some(true),
                _ => None,
            })
        } else {
            None
        };
        let in_menus = trust_menus && matches!(raw.role.as_str(), "AXMenuBar" | "AXMenuBarItem" | "AXMenu" | "AXMenuItem");
        let offscreen = !in_menus
            && (raw.rect.is_empty()
                || clip.is_some_and(|c| raw.rect.right <= c.left || raw.rect.left >= c.right || raw.rect.bottom <= c.top || raw.rect.top >= c.bottom));
        let listed = depth == 0 || !(wrapper(&raw.role) && name.is_empty() && raw.identifier.is_empty());
        // Children: tables and outlines can hold thousands of rows; read the visible ones.
        let mut kids = if matches!(raw.role.as_str(), "AXTable" | "AXOutline") {
            let v = attr_elements(&el, "AXVisibleRows");
            if v.is_empty() { raw.children } else { v }
        } else {
            raw.children
        };
        kids.truncate(MAX_CHILDREN);
        if depth < limits.max_depth {
            for k in kids.into_iter().rev() {
                stack.push((k, depth + 1, raw.role.clone()));
            }
        }
        if listed {
            let index = out.len();
            out.push(Seen {
                el,
                secure,
                node: Node {
                    index,
                    role,
                    name: name.trim().to_string(),
                    value: if secure { None } else { value },
                    automation_id: raw.identifier,
                    enabled: raw.enabled,
                    offscreen,
                    is_password: secure,
                    toggled,
                    rect: raw.rect,
                    depth,
                },
            });
        }
    }
    // Rows and cells usually carry their text in a static-text child: name them after it.
    for i in 0..out.len() {
        if !out[i].node.name.is_empty() || !matches!(out[i].node.role.as_str(), "listitem" | "treeitem" | "dataitem") {
            continue;
        }
        let d = out[i].node.depth;
        let mut j = i + 1;
        while j < out.len() && out[j].node.depth > d {
            if out[j].node.role == "text" && !out[j].node.name.is_empty() {
                let n = out[j].node.name.clone();
                out[i].node.name = n;
                break;
            }
            j += 1;
        }
    }
    out
}

// ------------------------------------------------------------------------------ windows

#[derive(Debug, Clone)]
struct CgWin {
    id: u32,
    pid: u32,
    owner: String,
    title: String,
    layer: i64,
    alpha: f64,
    rect: Rect,
}

/// On-screen windows, front to back.
fn cg_windows() -> Vec<CgWin> {
    unsafe {
        let Some(list) = Cf::own(CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, 0)) else {
            return vec![];
        };
        let mut out = vec![];
        for d in cf_array(list.ptr()) {
            let d = d.ptr();
            let num = |k: CFStringRef| cf_to_f64(dict_get(d, k));
            let mut r = CGRect::default();
            let b = dict_get(d, kCGWindowBounds);
            if b.is_null() || !CGRectMakeWithDictionaryRepresentation(b, &mut r) {
                continue;
            }
            out.push(CgWin {
                id: num(kCGWindowNumber).unwrap_or(0.0) as u32,
                pid: num(kCGWindowOwnerPID).unwrap_or(0.0) as u32,
                owner: cf_to_string(dict_get(d, kCGWindowOwnerName)).unwrap_or_default(),
                title: cf_to_string(dict_get(d, kCGWindowName)).unwrap_or_default(),
                layer: num(kCGWindowLayer).unwrap_or(0.0) as i64,
                alpha: num(kCGWindowAlpha).unwrap_or(1.0),
                rect: to_rect(r.origin, r.size),
            });
        }
        out
    }
}

/// Window-server and system UI processes whose windows are never targets.
const SYSTEM_OWNERS: &[&str] = &[
    "Window Server", "Dock", "SystemUIServer", "Control Center", "ControlCenter", "Notification Center", "NotificationCenter",
    "Spotlight", "WindowManager", "loginwindow", "TextInputMenuAgent", "Wallpaper", "screencaptureui", "CursorUIViewService",
    "universalAccessAuthWarn", "AutoFill", "Siri", "talagent",
];

/// Terminal apps: never targets (they host the CLI that drives us), like Windows Terminal on Windows.
const TERMINAL_APPS: &[&str] = &["Terminal", "iTerm2", "iTerm", "Warp", "Alacritty", "kitty", "WezTerm", "wezterm-gui", "Ghostty", "Hyper", "Tabby"];

/// Full path of a process's executable.
fn process_path(pid: u32) -> Option<String> {
    let mut buf = vec![0u8; 4096];
    let n = unsafe { proc_pidpath(pid as i32, buf.as_mut_ptr() as *mut c_void, buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

/// The .app bundle that contains a process, if any.
fn bundle_of(pid: u32) -> Option<String> {
    let p = process_path(pid)?;
    let i = p.find(".app/")?;
    Some(p[..i + 4].to_string())
}

/// Background mode (see [`Platform::set_background`]): no synthetic mouse or keyboard input.
pub static BACKGROUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct MacPlatform {
    /// Live elements: last snapshot first, then elements resolved by queries.
    table: Vec<Cf>,
    own_pids: Vec<u32>,
    /// Apps whose AX tree was switched on (Chromium and Electron build it on request).
    enabled_ax: HashSet<u32>,
    /// Frames before "maximize", for "restore".
    saved_frames: HashMap<isize, Rect>,
}

impl MacPlatform {
    pub fn new() -> Result<Self> {
        if !trusted(false) {
            static ASKED: std::sync::Once = std::sync::Once::new();
            ASKED.call_once(|| {
                trusted(true);
            });
            if !trusted(false) {
                bail!("bungeejump needs Accessibility access to see and control apps: open System Settings → Privacy & Security → Accessibility, turn bungeejump on (or the terminal you run bj from), then try again");
            }
        }
        unsafe {
            // A hung app must not stall every call for the default 6 s.
            AXUIElementSetMessagingTimeout(system_wide().ptr(), 2.0);
        }
        kill::install();
        Ok(Self { table: vec![], own_pids: vec![std::process::id()], enabled_ax: HashSet::new(), saved_frames: HashMap::new() })
    }

    fn el(&self, r: ElementRef) -> Result<&Cf> {
        self.table.get(r.0).ok_or_else(|| anyhow!("stale element ref {}", r.0))
    }

    fn push(&mut self, e: Cf) -> ElementRef {
        self.table.push(e);
        ElementRef(self.table.len() - 1)
    }

    fn is_terminal(&self, w: &WindowInfo) -> bool {
        let excluded = std::env::var("BJ_EXCLUDE_PROCESSES").unwrap_or_else(|_| "Claude".into());
        self.own_pids.contains(&w.pid)
            || excluded.split(',').any(|p| !p.trim().is_empty() && w.process.eq_ignore_ascii_case(p.trim()))
            || TERMINAL_APPS.iter().any(|t| w.process.eq_ignore_ascii_case(t))
    }

    /// Chromium browsers and Electron apps expose their content only when asked.
    fn enable_ax(&mut self, pid: u32, process: &str) {
        if !self.enabled_ax.insert(pid) {
            return;
        }
        let app = app_element(pid);
        set_attr(&app, "AXManualAccessibility", cf_bool(true));
        const CHROMIUM: &[&str] = &["Google Chrome", "Microsoft Edge", "Brave Browser", "Arc", "Opera", "Vivaldi", "Chromium", "Comet", "Google Chrome Canary"];
        if CHROMIUM.iter().any(|c| process.eq_ignore_ascii_case(c)) {
            set_attr(&app, "AXEnhancedUserInterface", cf_bool(true));
        }
    }

    /// AX titles of an app's windows by CGWindowID (CG titles need Screen Recording permission).
    fn ax_titles(pid: u32) -> HashMap<u32, (String, String)> {
        let app = app_element(pid);
        unsafe {
            AXUIElementSetMessagingTimeout(app.ptr(), 0.5);
        }
        let mut m = HashMap::new();
        for w in attr_elements(&app, "AXWindows") {
            if let Some(id) = window_id(&w) {
                m.insert(id, (attr_string(&w, "AXTitle").unwrap_or_default(), attr_string(&w, "AXSubrole").unwrap_or_default()));
            }
        }
        m
    }

    /// User windows, front to back: on-screen, normal layer, not system UI. `titled_only` drops
    /// untitled helper windows (they keep their app name as title otherwise).
    fn enum_windows(&self, titled_only: bool) -> Vec<WindowInfo> {
        let cg = cg_windows();
        let mut titles: HashMap<u32, HashMap<u32, (String, String)>> = HashMap::new();
        let mut out = vec![];
        for w in cg {
            if w.layer != 0 || w.alpha <= 0.0 || w.rect.right - w.rect.left < 40 || w.rect.bottom - w.rect.top < 40 {
                continue;
            }
            if SYSTEM_OWNERS.iter().any(|s| w.owner == *s) {
                continue;
            }
            // CG titles need Screen Recording permission; without it, ask the app (AX) instead.
            let ax = if w.title.is_empty() { titles.entry(w.pid).or_insert_with(|| Self::ax_titles(w.pid)).get(&w.id).cloned() } else { None };
            let (ax_title, subrole) = ax.clone().unwrap_or_default();
            let mut title = if w.title.is_empty() { ax_title } else { w.title.clone() };
            if title.is_empty() {
                // Not an AX window of its app (a tooltip, a drag image) or truly untitled.
                if titled_only && (ax.is_none() || !matches!(subrole.as_str(), "AXStandardWindow" | "AXDialog" | "AXSystemDialog" | "AXFloatingWindow")) {
                    continue;
                }
                title = w.owner.clone();
            }
            out.push(WindowInfo { handle: w.id as isize, title, class: subrole, pid: w.pid, process: w.owner });
        }
        out
    }

    fn window_info_by_id(&self, id: u32) -> Option<WindowInfo> {
        let w = cg_windows().into_iter().find(|w| w.id == id)?;
        let (ax_title, subrole) = if w.title.is_empty() { Self::ax_titles(w.pid).remove(&w.id).unwrap_or_default() } else { Default::default() };
        let title = if !w.title.is_empty() { w.title } else if !ax_title.is_empty() { ax_title } else { w.owner.clone() };
        Some(WindowInfo { handle: w.id as isize, title, class: subrole, pid: w.pid, process: w.owner })
    }

    /// The AX element of a window: by window id, else by title, else the app's focused window.
    fn ax_window(&self, w: &WindowInfo) -> Result<Cf> {
        let app = app_element(w.pid);
        let wins = attr_elements(&app, "AXWindows");
        if let Some(x) = wins.iter().find(|x| window_id(x) == Some(w.handle as u32)) {
            return Ok(x.clone());
        }
        if let Some(x) = wins.iter().find(|x| !w.title.is_empty() && attr_string(x, "AXTitle").as_deref() == Some(w.title.as_str())) {
            return Ok(x.clone());
        }
        attr(&app, "AXFocusedWindow")
            .or_else(|| attr(&app, "AXMainWindow"))
            .or_else(|| wins.first().cloned())
            .ok_or_else(|| anyhow!("{} ({}) exposes no accessible window", w.title, w.process))
    }

    fn frontmost_pid(&self) -> Option<u32> {
        let app = attr(&system_wide(), "AXFocusedApplication")?;
        let pid = pid_of(&app);
        (pid > 0).then_some(pid as u32)
    }

    /// Candidate roots for live queries: foreground window, the other windows of its app, open
    /// context menus, then the app's menu bar.
    fn query_roots(&mut self) -> Result<Vec<(Cf, Option<Rect>, bool)>> {
        let fg = self.foreground_window()?;
        self.enable_ax(fg.pid, &fg.process);
        let app = app_element(fg.pid);
        let mut roots: Vec<(Cf, Option<Rect>, bool)> = vec![];
        let fg_el = self.ax_window(&fg).ok();
        if let Some(e) = &fg_el {
            roots.push((e.clone(), frame_of(e), false));
        }
        for w in attr_elements(&app, "AXWindows") {
            if fg_el.as_ref().is_some_and(|f| window_id(f) == window_id(&w)) {
                continue;
            }
            let fr = frame_of(&w);
            roots.push((w, fr, false));
        }
        for c in attr_elements(&app, "AXChildren") {
            if attr_string(&c, "AXRole").as_deref() == Some("AXMenu") {
                roots.push((c, None, true));
            }
        }
        if let Some(mb) = attr(&app, "AXMenuBar") {
            roots.push((mb, None, true));
        }
        Ok(roots)
    }

    /// Menu items live in the menu bar and in open menus on a Mac, not in windows: look there first.
    fn order_roots(mut roots: Vec<(Cf, Option<Rect>, bool)>, role: Option<&str>) -> Vec<(Cf, Option<Rect>, bool)> {
        if matches!(role, Some("menuitem" | "menu" | "menubar")) {
            roots.sort_by_key(|(_, _, menus)| !*menus);
        }
        roots
    }

    fn query_once(&mut self, sel: &Selector) -> Result<Vec<Cf>> {
        let Selector::Query { role, name, name_re, automation_id } = sel else { unreachable!() };
        let want_role = role.as_deref().map(neutral_role);
        let roots = Self::order_roots(self.query_roots()?, want_role.as_deref());
        for (root, clip, menus) in roots {
            // The menu bar holds only menu items: skip it for other roles.
            if menus && want_role.as_deref().is_some_and(|r| !matches!(r, "menuitem" | "menu" | "menubar")) {
                continue;
            }
            let mut hits: Vec<(bool, Cf)> = vec![];
            for s in walk(&root, &QUERY_LIMITS, clip, menus) {
                if let Some(r) = &want_role {
                    if s.node.role != *r {
                        continue;
                    }
                }
                if let Some(n) = name {
                    if !names_match(n, &s.node.name) {
                        continue;
                    }
                }
                if let Some(re) = name_re {
                    if !re.is_match(&s.node.name) {
                        continue;
                    }
                }
                if let Some(a) = automation_id {
                    if s.node.automation_id != *a {
                        continue;
                    }
                }
                hits.push((!s.node.offscreen && s.node.enabled, s.el));
            }
            if !hits.is_empty() {
                hits.sort_by_key(|(u, _)| !*u);
                return Ok(hits.into_iter().map(|(_, e)| e).collect());
            }
        }
        Ok(vec![])
    }

    fn query_usable(&mut self, sel: &Selector) -> Result<usize> {
        let Selector::Query { role, name, name_re, automation_id } = sel else { return Ok(1) };
        let want_role = role.as_deref().map(neutral_role);
        let roots = Self::order_roots(self.query_roots()?, want_role.as_deref());
        for (root, clip, menus) in roots {
            if menus && want_role.as_deref().is_some_and(|r| !matches!(r, "menuitem" | "menu" | "menubar")) {
                continue;
            }
            let (mut any, mut usable) = (false, 0);
            for s in walk(&root, &QUERY_LIMITS, clip, menus) {
                let ok = want_role.as_ref().is_none_or(|r| s.node.role == *r)
                    && name.as_ref().is_none_or(|n| names_match(n, &s.node.name))
                    && name_re.as_ref().is_none_or(|re| re.is_match(&s.node.name))
                    && automation_id.as_ref().is_none_or(|a| s.node.automation_id == *a);
                if ok {
                    any = true;
                    if !s.node.offscreen && s.node.enabled {
                        usable += 1;
                    }
                }
            }
            if any {
                return Ok(usable);
            }
        }
        Ok(0)
    }

    fn role_of(e: &Cf) -> String {
        attr_string(e, "AXRole").unwrap_or_default()
    }

    fn click_element(&mut self, e: &Cf) -> Result<()> {
        let _ = perform_action(e, "AXScrollToVisible");
        let rect = frame_of(e).unwrap_or_default();
        if rect.is_empty() {
            bail!("element has no on-screen rectangle");
        }
        let (x, y) = rect.center();
        self.click(x, y)
    }

    /// AXPress with a short reply budget: an app that opens a modal dialog from the press does not
    /// answer until the dialog closes, so a timeout means "pressed, pending".
    fn ax_press(&self, e: &Cf, action: &'static str) -> Option<Result<Performed>> {
        unsafe {
            AXUIElementSetMessagingTimeout(e.ptr(), 0.5);
        }
        let err = perform_action(e, action);
        unsafe {
            AXUIElementSetMessagingTimeout(e.ptr(), 0.0); // back to the global default
        }
        kill::note_injected();
        match err {
            kAXErrorSuccess => Some(Ok(Performed { via: "invoke", pending: false })),
            kAXErrorCannotComplete => Some(Ok(Performed { via: "invoke", pending: true })),
            _ => None,
        }
    }

    fn press(&mut self, e: &Cf) -> Result<Performed> {
        let acts = actions(e);
        let role = Self::role_of(e);
        if acts.iter().any(|a| a == "AXPress") {
            if let Some(r) = self.ax_press(e, "AXPress") {
                return r;
            }
        }
        if acts.iter().any(|a| a == "AXPick") {
            if let Some(r) = self.ax_press(e, "AXPick") {
                return r;
            }
        }
        if matches!(role.as_str(), "AXRow" | "AXCell" | "AXOutlineRow") && settable(e, "AXSelected") && set_attr(e, "AXSelected", cf_bool(true)) {
            kill::note_injected();
            return Ok(Performed { via: "select", pending: false });
        }
        if acts.iter().any(|a| a == "AXShowMenu") && perform_action(e, "AXShowMenu") == kAXErrorSuccess {
            kill::note_injected();
            return Ok(Performed { via: "expand", pending: false });
        }
        self.click_element(e)?;
        Ok(Performed { via: "click", pending: false })
    }

    fn focus(&mut self, e: &Cf) -> bool {
        set_attr(e, "AXFocused", cf_bool(true))
    }

    fn set_value(&mut self, e: &Cf, text: &str) -> Result<Performed> {
        if settable(e, "AXValue") && attr_string(e, "AXSubrole").as_deref() != Some("AXSecureTextField") {
            let s = cfstring(text);
            if set_attr(e, "AXValue", s.ptr()) {
                kill::note_injected();
                // Read-back: some controls accept the value but ignore it.
                std::thread::sleep(Duration::from_millis(15));
                if attr_string(e, "AXValue").as_deref() == Some(text) {
                    return Ok(Performed { via: "value", pending: false });
                }
            }
        }
        // Fallback: focus, select all, type.
        if !self.focus(e) {
            self.click_element(e)?;
        }
        self.inject_keys("cmd+a")?;
        if text.is_empty() {
            self.inject_keys("backspace")?;
        } else {
            self.inject_text(text)?;
        }
        Ok(Performed { via: "keys", pending: false })
    }

    /// Find a named item (menu item, row, list item) inside `root`.
    fn find_item(root: &Cf, option: &str) -> Option<Cf> {
        let lim = WalkLimits { max_nodes: 1500, max_depth: 12, budget: Duration::from_millis(800) };
        let items: Vec<Seen> = walk(root, &lim, None, true)
            .into_iter()
            .filter(|s| matches!(s.node.role.as_str(), "menuitem" | "listitem" | "treeitem" | "dataitem" | "radiobutton" | "text"))
            .collect();
        let ol = option.to_lowercase();
        let pick = items.iter().position(|s| names_match(option, &s.node.name))
            .or_else(|| items.iter().position(|s| !s.node.name.is_empty() && s.node.name.to_lowercase().starts_with(&ol)))?;
        Some(items.into_iter().nth(pick)?.el)
    }

    fn choose(&mut self, item: &Cf) -> Result<Performed> {
        let role = Self::role_of(item);
        let _ = perform_action(item, "AXScrollToVisible");
        if matches!(role.as_str(), "AXMenuItem" | "AXRadioButton") {
            if let Some(r) = self.ax_press(item, "AXPress") {
                return r.map(|_| Performed { via: "select", pending: false });
            }
        }
        // A row's text: select the row itself.
        let target = if role == "AXStaticText" || role == "AXCell" {
            attr(item, "AXParent").filter(|p| matches!(Self::role_of(p).as_str(), "AXRow" | "AXCell")).unwrap_or_else(|| item.clone())
        } else {
            item.clone()
        };
        let target = if Self::role_of(&target) == "AXCell" { attr(&target, "AXParent").unwrap_or(target) } else { target };
        if settable(&target, "AXSelected") && set_attr(&target, "AXSelected", cf_bool(true)) {
            kill::note_injected();
            return Ok(Performed { via: "select", pending: false });
        }
        self.click_element(&target)?;
        Ok(Performed { via: "click", pending: false })
    }

    fn select_option(&mut self, e: &Cf, option: &str) -> Result<Performed> {
        let role = Self::role_of(e);
        // Lists and tables: select the row in place.
        if matches!(role.as_str(), "AXList" | "AXTable" | "AXOutline" | "AXRadioGroup" | "AXTabGroup") {
            if let Some(item) = Self::find_item(e, option) {
                return self.choose(&item);
            }
            bail!("option {option:?} not found");
        }
        // Pop-up buttons and combo boxes: open the menu or list, then choose.
        let acts = actions(e);
        if acts.iter().any(|a| a == "AXShowMenu") {
            let _ = perform_action(e, "AXShowMenu");
        } else if acts.iter().any(|a| a == "AXPress") {
            let _ = perform_action(e, "AXPress");
        } else {
            self.click_element(e)?;
        }
        kill::note_injected();
        std::thread::sleep(Duration::from_millis(80));
        let q = Selector::Query { role: Some("menuitem".into()), name: Some(option.into()), name_re: None, automation_id: None };
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            let found = Self::find_item(e, option).or_else(|| self.query_once(&q).ok().and_then(|v| v.into_iter().next()));
            if let Some(item) = found {
                return self.choose(&item);
            }
            if Instant::now() > deadline {
                // An editable combo box takes the text itself.
                if role == "AXComboBox" && settable(e, "AXValue") {
                    let _ = self.inject_keys("escape");
                    let s = cfstring(option);
                    if set_attr(e, "AXValue", s.ptr()) {
                        return Ok(Performed { via: "value", pending: false });
                    }
                }
                let _ = self.inject_keys("escape");
                bail!("option {option:?} not found");
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn vertical_scroll_value(e: &Cf) -> Option<f64> {
        let sa = if Self::role_of(e) == "AXScrollArea" { Some(e.clone()) } else { attr(e, "AXParent").filter(|p| Self::role_of(p) == "AXScrollArea") };
        let bar = attr(sa.as_ref()?, "AXVerticalScrollBar")?;
        attr(&bar, "AXValue").and_then(|v| cf_to_f64(v.ptr()))
    }

    fn find_in_list(&mut self, e: &Cf, text: &str) -> Result<Performed> {
        let needle = text.to_lowercase();
        for _ in 0..40 {
            let lim = WalkLimits { max_nodes: 3000, max_depth: 12, budget: Duration::from_millis(1000) };
            let items = walk(e, &lim, None, false);
            let hit = items.iter().position(|s| s.node.index > 0 && names_match(text, &s.node.name))
                .or_else(|| items.iter().position(|s| s.node.index > 0 && s.node.name.to_lowercase().contains(&needle)));
            if let Some(i) = hit {
                let item = items.into_iter().nth(i).unwrap().el;
                return self.choose(&item);
            }
            // Not on screen yet: scroll the list down and look again, until it stops moving.
            let before = Self::vertical_scroll_value(e);
            let rect = frame_of(e).unwrap_or_default();
            if rect.is_empty() || before.is_none_or(|v| v >= 0.999) {
                break;
            }
            let (x, y) = rect.center();
            if self.pointer(&Pointer::Scroll { x, y, clicks: 4 }).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(60));
            if Self::vertical_scroll_value(e) == before {
                break;
            }
        }
        bail!("no item containing {text:?} in list")
    }

    /// Start an app; returns the process name its windows will have, when known.
    fn spawn_app(&mut self, app: &str) -> Result<Option<String>> {
        let a = app.trim();
        if let Some((target, process)) = alias(a) {
            open(&["-a", target])?;
            return Ok(Some(process.to_string()));
        }
        let looks_like_target = a.contains("://") || a.starts_with('/') || a.starts_with('~') || a.ends_with(".app");
        if looks_like_target {
            let p = if let Some(rest) = a.strip_prefix('~') { format!("{}{}", std::env::var("HOME").unwrap_or_default(), rest) } else { a.to_string() };
            open(&[&p])?;
            return Ok(None);
        }
        if let Some(found) = apps::find(a) {
            open(&[&found.id])?;
            return Ok(Some(found.name));
        }
        // Not in the index: LaunchServices knows apps anywhere on disk; an unknown name is an error.
        open(&["-a", a]).map_err(|_| anyhow!("no installed app called \"{a}\""))?;
        Ok(Some(a.to_string()))
    }

    fn current_mouse() -> CGPoint {
        unsafe {
            let e = CGEventCreate(std::ptr::null());
            if e.is_null() {
                return CGPoint::default();
            }
            let p = CGEventGetLocation(e);
            CFRelease(e as CFTypeRef);
            p
        }
    }

    /// Bounds of the display that contains a point, minus the menu bar on that display.
    fn usable_display_rect(&self, x: i32, y: i32, pid: u32) -> Rect {
        unsafe {
            let mut ids = [0u32; 4];
            let mut n = 0u32;
            let p = CGPoint { x: x as f64, y: y as f64 };
            let id = if CGGetDisplaysWithPoint(p, 4, ids.as_mut_ptr(), &mut n) == 0 && n > 0 { ids[0] } else { CGMainDisplayID() };
            let b = CGDisplayBounds(id);
            let mut r = to_rect(b.origin, b.size);
            let menu_h = attr(&app_element(pid), "AXMenuBar").and_then(|m| frame_of(&m)).map(|f| f.bottom - f.top).filter(|h| (10..80).contains(h)).unwrap_or(25);
            r.top += menu_h;
            r
        }
    }
}

/// Run `open` (LaunchServices) and wait for it: it returns as soon as the app was asked to start.
fn open(args: &[&str]) -> Result<()> {
    use std::process::{Command, Stdio};
    let out = Command::new("/usr/bin/open")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("open {args:?}"))?;
    if !out.status.success() {
        bail!("open {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

fn osascript(script: &str) -> Result<String> {
    let out = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", script])
        .stdin(std::process::Stdio::null())
        .output()
        .context("osascript")?;
    if !out.status.success() {
        bail!("osascript: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Names people (and the shared planner prompt, written for Windows) use for macOS apps:
/// (what `open -a` takes, the process name its windows have).
fn alias(app: &str) -> Option<(&'static str, &'static str)> {
    Some(match app.to_lowercase().as_str() {
        "notepad" | "textedit" | "text edit" | "wordpad" => ("TextEdit", "TextEdit"),
        "calculator" | "calc" => ("Calculator", "Calculator"),
        "preview" => ("Preview", "Preview"),
        "file explorer" | "explorer" | "files" | "finder" => ("Finder", "Finder"),
        "settings" | "system settings" | "system preferences" | "control panel" | "ms-settings:" => ("System Settings", "System Settings"),
        "edge" | "microsoft edge" => ("Microsoft Edge", "Microsoft Edge"),
        "browser" | "safari" => ("Safari", "Safari"),
        "chrome" | "google chrome" => ("Google Chrome", "Google Chrome"),
        "firefox" | "mozilla firefox" => ("Firefox", "Firefox"),
        "vs code" | "vscode" | "visual studio code" | "code" => ("Visual Studio Code", "Code"),
        "terminal" | "windows terminal" | "cmd" | "command prompt" | "powershell" => ("Terminal", "Terminal"),
        "word" | "microsoft word" => ("Microsoft Word", "Microsoft Word"),
        "excel" | "microsoft excel" => ("Microsoft Excel", "Microsoft Excel"),
        "powerpoint" | "microsoft powerpoint" => ("Microsoft PowerPoint", "Microsoft PowerPoint"),
        "outlook" | "microsoft outlook" => ("Microsoft Outlook", "Microsoft Outlook"),
        "teams" | "microsoft teams" => ("Microsoft Teams", "Microsoft Teams"),
        "task manager" | "activity monitor" => ("Activity Monitor", "Activity Monitor"),
        "mail" | "apple mail" => ("Mail", "Mail"),
        "messages" | "imessage" => ("Messages", "Messages"),
        "notes" | "apple notes" | "sticky notes" => ("Notes", "Notes"),
        "music" | "apple music" | "itunes" => ("Music", "Music"),
        "photos" => ("Photos", "Photos"),
        "calendar" => ("Calendar", "Calendar"),
        "app store" | "microsoft store" | "store" => ("App Store", "App Store"),
        _ => return None,
    })
}

// ------------------------------------------------------------------------------ input

/// US-layout virtual key codes (kVK_*). Keys are physical positions.
fn keycode(k: &str) -> Option<u16> {
    Some(match k {
        "a" => 0, "s" => 1, "d" => 2, "f" => 3, "h" => 4, "g" => 5, "z" => 6, "x" => 7, "c" => 8, "v" => 9,
        "b" => 11, "q" => 12, "w" => 13, "e" => 14, "r" => 15, "y" => 16, "t" => 17,
        "1" => 18, "2" => 19, "3" => 20, "4" => 21, "6" => 22, "5" => 23, "=" | "plus" => 24, "9" => 25, "7" => 26,
        "-" | "minus" => 27, "8" => 28, "0" => 29, "]" => 30, "o" => 31, "u" => 32, "[" => 33, "i" => 34, "p" => 35,
        "enter" | "return" => 36, "l" => 37, "j" => 38, "'" => 39, "k" => 40, ";" => 41, "\\" => 42,
        "," | "comma" => 43, "/" => 44, "n" => 45, "m" => 46, "." | "period" => 47,
        "tab" => 48, "space" => 49, "`" => 50, "backspace" => 51, "esc" | "escape" => 53,
        "home" => 115, "pageup" | "pgup" => 116, "delete" | "del" => 117, "end" => 119, "pagedown" | "pgdn" => 121,
        "left" => 123, "right" => 124, "down" => 125, "up" => 126, "help" | "insert" | "ins" => 114,
        "f1" => 122, "f2" => 120, "f3" => 99, "f4" => 118, "f5" => 96, "f6" => 97, "f7" => 98, "f8" => 100,
        "f9" => 101, "f10" => 109, "f11" => 103, "f12" => 111, "f13" => 105, "f14" => 107, "f15" => 113,
        "f16" => 106, "f17" => 64, "f18" => 79, "f19" => 80, "f20" => 90,
        _ => return None,
    })
}

const KC_COMMAND: u16 = 55;
const KC_SHIFT: u16 = 56;
const KC_OPTION: u16 = 58;
const KC_CONTROL: u16 = 59;
const KC_RETURN: u16 = 36;
const KC_TAB: u16 = 48;

/// A modifier name -> (its key, its flag). The shared planner speaks in Windows shortcuts
/// (ctrl+s, ctrl+a, ctrl+enter): on a Mac those are Command shortcuts, so "ctrl" is Command.
/// The real Control key is "macctrl".
fn modifier(k: &str) -> Option<(u16, u64)> {
    Some(match k {
        "ctrl" | "control" | "cmd" | "command" | "win" | "meta" | "super" => (KC_COMMAND, kCGEventFlagMaskCommand),
        "macctrl" | "rawctrl" | "ctl" => (KC_CONTROL, kCGEventFlagMaskControl),
        "alt" | "option" | "opt" => (KC_OPTION, kCGEventFlagMaskAlternate),
        "shift" => (KC_SHIFT, kCGEventFlagMaskShift),
        _ => return None,
    })
}

/// Windows shortcuts whose Mac equivalent is not simply "ctrl -> Command" (text navigation,
/// tab switching, closing a window, redo).
fn mac_chord(chord: &str) -> String {
    let c = chord.to_lowercase().replace(' ', "");
    let mapped = match c.as_str() {
        "ctrl+tab" => "macctrl+tab",
        "ctrl+shift+tab" => "macctrl+shift+tab",
        "ctrl+backspace" => "alt+backspace",
        "ctrl+delete" | "ctrl+del" => "alt+delete",
        "ctrl+left" => "alt+left",
        "ctrl+right" => "alt+right",
        "ctrl+shift+left" => "alt+shift+left",
        "ctrl+shift+right" => "alt+shift+right",
        "home" => "cmd+left",
        "end" => "cmd+right",
        "shift+home" => "cmd+shift+left",
        "shift+end" => "cmd+shift+right",
        "ctrl+home" => "cmd+up",
        "ctrl+end" => "cmd+down",
        "ctrl+shift+home" => "cmd+shift+up",
        "ctrl+shift+end" => "cmd+shift+down",
        "alt+f4" => "cmd+w",
        "ctrl+y" => "cmd+shift+z",
        "ctrl+h" => "cmd+alt+f", // find and replace
        "f5" | "ctrl+r" => "cmd+r",
        "alt+left" => "cmd+[", // back
        "alt+right" => "cmd+]", // forward
        _ => return chord.to_string(),
    };
    mapped.to_string()
}

/// Flags real keyboards set on navigation and function keys (some apps check them).
fn key_flags(code: u16) -> u64 {
    match code {
        123..=126 => kCGEventFlagMaskNumericPad | kCGEventFlagMaskSecondaryFn,
        114..=122 | 96..=111 | 64 | 79 | 80 | 90 => kCGEventFlagMaskSecondaryFn,
        _ => 0,
    }
}

/// Post one event, tagged as ours. Checks the kill switch and background mode first.
fn post(e: CGEventRef) -> Result<()> {
    if e.is_null() {
        bail!("could not create an input event");
    }
    let r = (|| {
        if kill::requested() {
            bail!("KILLED");
        }
        if BACKGROUND.load(Ordering::SeqCst) {
            bail!("this step needs the mouse or keyboard, but background mode is on (bungeejump only uses accessibility actions there)");
        }
        unsafe {
            CGEventSetIntegerValueField(e, kCGEventSourceUserData, INJECT_TAG as i64);
            CGEventPost(kCGHIDEventTap, e);
        }
        kill::note_injected();
        Ok(())
    })();
    unsafe { CFRelease(e as CFTypeRef) };
    r
}

/// Post without the kill and background checks: only for releasing keys and buttons we pressed.
fn post_unchecked(e: CGEventRef) {
    if e.is_null() {
        return;
    }
    unsafe {
        CGEventSetIntegerValueField(e, kCGEventSourceUserData, INJECT_TAG as i64);
        CGEventPost(kCGHIDEventTap, e);
        CFRelease(e as CFTypeRef);
    }
}

fn modifier_flag(code: u16) -> u64 {
    match code {
        KC_COMMAND => kCGEventFlagMaskCommand,
        KC_CONTROL => kCGEventFlagMaskControl,
        KC_OPTION => kCGEventFlagMaskAlternate,
        KC_SHIFT => kCGEventFlagMaskShift,
        _ => 0,
    }
}

fn key_event(code: u16, down: bool, flags: u64) -> CGEventRef {
    unsafe {
        let e = CGEventCreateKeyboardEvent(std::ptr::null(), code, down);
        if !e.is_null() {
            CGEventSetFlags(e, flags);
        }
        e
    }
}

fn mouse_event(ty: u32, x: f64, y: f64, button: u32, click_state: i64) -> CGEventRef {
    unsafe {
        let e = CGEventCreateMouseEvent(std::ptr::null(), ty, CGPoint { x, y }, button);
        if !e.is_null() && click_state > 0 {
            CGEventSetIntegerValueField(e, kCGMouseEventClickState, click_state);
        }
        e
    }
}

fn tap_key(code: u16, flags: u64) -> Result<()> {
    post(key_event(code, true, flags))?;
    post(key_event(code, false, flags))
}

/// Keystroke typing: each character as a key event carrying its Unicode text (layout independent).
fn type_keys(text: &str) -> Result<()> {
    let gap = std::env::var("BJ_TYPE_GAP_US").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(1000);
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\r' => {
                if chars.get(i + 1) == Some(&'\n') {
                    i += 1;
                }
                tap_key(KC_RETURN, 0)?;
            }
            '\n' => tap_key(KC_RETURN, 0)?,
            '\t' => tap_key(KC_TAB, 0)?,
            _ => {
                let mut units = [0u16; 2];
                let units = c.encode_utf16(&mut units);
                // The key code of the US key for plain letters, digits and space (apps that read key
                // codes, such as web shortcuts, see a sensible key); the text is what gets typed.
                let lc = c.to_ascii_lowercase().to_string();
                let code = if c.is_ascii_alphanumeric() || c == ' ' { keycode(if c == ' ' { "space" } else { &lc }).unwrap_or(0) } else { 0 };
                for down in [true, false] {
                    let e = key_event(code, down, 0);
                    if !e.is_null() {
                        unsafe { CGEventKeyboardSetUnicodeString(e, units.len(), units.as_ptr()) };
                    }
                    post(e)?;
                }
            }
        }
        i += 1;
        if gap > 0 && i < chars.len() {
            std::thread::sleep(Duration::from_micros(gap));
        }
    }
    Ok(())
}

mod clipboard {
    //! Paste through the general pasteboard with `pbcopy`/`pbpaste`, restoring the user's text.
    use anyhow::{bail, Context, Result};
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    pub fn get() -> Option<String> {
        let out = Command::new("/usr/bin/pbpaste").stdin(Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn set(text: &str) -> Result<()> {
        let mut c = Command::new("/usr/bin/pbcopy")
            .env("LANG", "en_US.UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .context("pbcopy")?;
        c.stdin.take().context("pbcopy stdin")?.write_all(text.as_bytes())?;
        if !c.wait()?.success() {
            bail!("pbcopy failed");
        }
        Ok(())
    }

    /// Paste `text`. Only when the clipboard holds plain text (or nothing): `pbcopy` replaces every
    /// type on the pasteboard, so an image or file the user copied would be lost.
    pub fn paste_text(text: &str, mut keys: impl FnMut(&str) -> Result<()>, landed: impl Fn() -> Option<bool>) -> Result<()> {
        let saved = get().context("clipboard unreadable")?;
        if saved.is_empty() && has_non_text()? {
            bail!("the clipboard holds non-text data");
        }
        set(text)?;
        keys("cmd+v")?;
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
        // Restore only if nobody else changed the clipboard meanwhile.
        if get().as_deref() == Some(text) {
            let _ = set(&saved);
        }
        if !ok {
            bail!("pasted text did not appear in the field");
        }
        Ok(())
    }

    fn has_non_text() -> Result<bool> {
        let info = super::osascript("clipboard info")?;
        Ok(!info.trim().is_empty())
    }
}

// ------------------------------------------------------------------------------ Platform

impl Platform for MacPlatform {
    fn target_window(&mut self) -> Result<WindowInfo> {
        let fg = self.foreground_window()?;
        if !self.is_terminal(&fg) {
            return Ok(fg);
        }
        self.windows()?.into_iter().find(|w| !self.is_terminal(w)).ok_or_else(|| anyhow!("no target window"))
    }

    fn foreground_window(&mut self) -> Result<WindowInfo> {
        if let Some(pid) = self.frontmost_pid() {
            let app = app_element(pid);
            if let Some(w) = attr(&app, "AXFocusedWindow").or_else(|| attr(&app, "AXMainWindow")) {
                if let Some(info) = window_id(&w).and_then(|id| self.window_info_by_id(id)) {
                    return Ok(info);
                }
            }
            // An app without a window in front (menu bar only): its frontmost window, if any.
            if let Some(w) = self.enum_windows(false).into_iter().find(|w| w.pid == pid) {
                return Ok(w);
            }
        }
        self.enum_windows(false).into_iter().next().ok_or_else(|| anyhow!("no foreground window"))
    }

    fn windows(&mut self) -> Result<Vec<WindowInfo>> {
        Ok(self.enum_windows(true).into_iter().filter(|w| !self.is_terminal(w)).collect())
    }

    fn activate(&mut self, w: &WindowInfo) -> Result<()> {
        if BACKGROUND.load(Ordering::SeqCst) {
            return Ok(()); // leave the user's foreground window alone
        }
        if kill::requested() {
            bail!("KILLED");
        }
        let app = app_element(w.pid);
        let win = self.ax_window(w).ok();
        let raise = |win: &Option<Cf>| {
            if let Some(x) = win {
                if attr_bool(x, "AXMinimized") == Some(true) {
                    set_attr(x, "AXMinimized", cf_bool(false));
                }
                let _ = perform_action(x, "AXRaise");
                set_attr(x, "AXMain", cf_bool(true));
            }
        };
        let settle = |me: &mut Self| {
            for _ in 0..15 {
                if me.frontmost_pid() == Some(w.pid) {
                    let focused = attr(&app_element(w.pid), "AXFocusedWindow").and_then(|f| window_id(&f));
                    if focused.is_none() || focused == Some(w.handle as u32) {
                        return true;
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        };
        set_attr(&app, "AXFrontmost", cf_bool(true));
        raise(&win);
        kill::note_injected();
        if settle(self) {
            return Ok(());
        }
        // LaunchServices activation always works for a regular app; then raise the window again.
        if let Some(b) = bundle_of(w.pid) {
            let _ = open(&["-a", &b]);
            std::thread::sleep(Duration::from_millis(150));
            raise(&win);
            if settle(self) {
                return Ok(());
            }
        }
        bail!("could not activate {:?}", w.title)
    }

    fn launch(&mut self, app: &str) -> Result<bool> {
        let before: Vec<isize> = self.windows()?.iter().map(|w| w.handle).collect();
        let process = self.spawn_app(app)?;
        let title_key = app.trim().to_lowercase();
        let proc_key: Option<String> = process.as_ref().and_then(|p| {
            crate::names::normalize(p).split(' ').find(|w| w.len() >= 4 && !matches!(*w, "google" | "microsoft")).map(String::from)
        });
        // A new window wins; an existing window of the app only when no new one shows up for a while.
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut existing_since: Option<Instant> = None;
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(60));
            let wins = self.windows()?;
            let matching: Vec<&WindowInfo> = wins
                .iter()
                .filter(|w| {
                    process.as_deref().is_some_and(|p| w.process.eq_ignore_ascii_case(p))
                        || w.title.to_lowercase().contains(&title_key)
                        || proc_key.as_deref().is_some_and(|k| w.process.to_lowercase().contains(k))
                })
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
        let t0 = Instant::now();
        self.enable_ax(w.pid, &w.process);
        let root = self.ax_window(w)?;
        let clip = frame_of(&root);
        let seen = walk(&root, &SNAPSHOT_LIMITS, clip, false);
        self.table.clear();
        let mut nodes = Vec::with_capacity(seen.len());
        for s in seen {
            nodes.push(s.node);
            self.table.push(s.el);
        }
        Ok(Snapshot { window: w.clone(), nodes, took: t0.elapsed() })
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
        let e = self.el(r)?.clone();
        let raw = read_raw(&e).ok_or_else(|| anyhow!("element is gone"))?;
        let parent_role = attr(&e, "AXParent").map(|p| Self::role_of(&p)).unwrap_or_default();
        let mut name = if !raw.title.is_empty() { raw.title.clone() } else { raw.desc.clone() };
        if name.is_empty() && raw.role == "AXStaticText" {
            name = value_text(&raw.value).unwrap_or_default();
        }
        if name.is_empty() {
            if let Some(t) = &raw.title_el {
                name = attr_string(t, "AXValue").or_else(|| attr_string(t, "AXTitle")).unwrap_or_default();
            }
        }
        Ok(Node {
            index: r.0,
            role: role_name(&raw.role, &raw.subrole, &parent_role, &raw.rect),
            name,
            value: None,
            automation_id: raw.identifier,
            enabled: raw.enabled,
            offscreen: raw.rect.is_empty(),
            is_password: raw.subrole == "AXSecureTextField",
            toggled: None,
            rect: raw.rect,
            depth: 0,
        })
    }

    fn focused(&mut self) -> Result<ElementRef> {
        let e = attr(&system_wide(), "AXFocusedUIElement").ok_or_else(|| anyhow!("no focused element"))?;
        Ok(self.push(e))
    }

    fn read_value(&mut self, r: ElementRef) -> Result<Option<String>> {
        let e = self.el(r)?.clone();
        if attr_string(&e, "AXSubrole").as_deref() == Some("AXSecureTextField") {
            return Ok(None);
        }
        let role = Self::role_of(&e);
        // Toggle state first.
        if matches!(role.as_str(), "AXCheckBox" | "AXRadioButton" | "AXSwitch" | "AXToggle") {
            let v = attr(&e, "AXValue").and_then(|v| cf_to_f64(v.ptr()));
            return Ok(Some(match v.map(|x| x as i64) {
                Some(1) => "on".into(),
                Some(0) => "off".into(),
                _ => "indeterminate".into(),
            }));
        }
        if let Some(v) = attr(&e, "AXValue") {
            if let Some(s) = cf_to_string(v.ptr()) {
                return Ok(Some(s));
            }
            if let Some(x) = cf_to_f64(v.ptr()) {
                return Ok(Some(if x.fract() == 0.0 { format!("{}", x as i64) } else { format!("{x}") }));
            }
        }
        if let Some(sel) = attr_bool(&e, "AXSelected") {
            return Ok(Some(if sel { "selected".into() } else { "unselected".into() }));
        }
        bail!("element has no readable value")
    }

    fn perform(&mut self, r: ElementRef, action: &Action) -> Result<Performed> {
        if kill::requested() {
            bail!("KILLED");
        }
        let e = self.el(r)?.clone();
        match action {
            Action::Press => self.press(&e),
            Action::SetValue(t) => self.set_value(&e, t),
            Action::Select(o) => self.select_option(&e, o),
            Action::Toggle(want) => {
                let state = |e: &Cf| attr(e, "AXValue").and_then(|v| cf_to_f64(v.ptr())).map(|x| x as i64);
                let Some(now) = state(&e) else { bail!("not toggleable: no on/off value") };
                if (now == 1) == *want {
                    return Ok(Performed { via: "toggle", pending: false });
                }
                // Press once, then wait for the state to change (re-reading at once can see the old value).
                match self.ax_press(&e, "AXPress") {
                    Some(Ok(_)) => {}
                    _ => self.click_element(&e)?,
                }
                let deadline = Instant::now() + Duration::from_millis(600);
                while Instant::now() < deadline {
                    if state(&e).map(|x| x == 1) == Some(*want) {
                        return Ok(Performed { via: "toggle", pending: false });
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                bail!("toggle did not reach requested state (three-state control?)")
            }
            Action::Focus => {
                if !self.focus(&e) {
                    self.click_element(&e)?;
                    return Ok(Performed { via: "click", pending: false });
                }
                kill::note_injected();
                // Focusing a row the way a keyboard would also selects it.
                let role = Self::role_of(&e);
                if matches!(role.as_str(), "AXRow" | "AXCell") && attr_bool(&e, "AXSelected") == Some(false) && set_attr(&e, "AXSelected", cf_bool(true)) {
                    return Ok(Performed { via: "focus+select", pending: false });
                }
                Ok(Performed { via: "focus", pending: false })
            }
            Action::Expand => {
                if settable(&e, "AXDisclosing") {
                    if set_attr(&e, "AXDisclosing", cf_bool(true)) {
                        kill::note_injected();
                        return Ok(Performed { via: "expand", pending: false });
                    }
                }
                if actions(&e).iter().any(|a| a == "AXShowMenu") && perform_action(&e, "AXShowMenu") == kAXErrorSuccess {
                    kill::note_injected();
                    return Ok(Performed { via: "expand", pending: false });
                }
                if Self::role_of(&e) == "AXDisclosureTriangle" || Self::role_of(&e) == "AXPopUpButton" || Self::role_of(&e) == "AXMenuBarItem" {
                    if let Some(r) = self.ax_press(&e, "AXPress") {
                        return r.map(|_| Performed { via: "expand", pending: false });
                    }
                }
                bail!("not expandable")
            }
            Action::ScrollIntoView => {
                if perform_action(&e, "AXScrollToVisible") != kAXErrorSuccess {
                    bail!("element cannot scroll itself into view");
                }
                Ok(Performed { via: "scroll_into_view", pending: false })
            }
            Action::Scroll { down, amount } => {
                let rect = frame_of(&e).unwrap_or_default();
                if rect.is_empty() {
                    bail!("element has no on-screen rectangle to scroll");
                }
                let (x, y) = rect.center();
                // About a page per step: 10 lines.
                let lines = 10 * (*amount as i32).max(1);
                self.pointer(&Pointer::Scroll { x, y, clicks: if *down { lines / 3 } else { -lines / 3 } })?;
                Ok(Performed { via: "wheel", pending: false })
            }
            Action::FindInList(t) => self.find_in_list(&e, t),
        }
    }

    fn inject_text(&mut self, text: &str) -> Result<()> {
        if kill::requested() {
            bail!("KILLED");
        }
        let mode = std::env::var("BJ_TEXT_MODE").unwrap_or_default();
        // Paste only into a text field: cmd+v elsewhere has its own meaning (Finder pastes files).
        let field = attr(&system_wide(), "AXFocusedUIElement");
        let in_text_field = field.as_ref().is_some_and(|f| {
            let role = Self::role_of(f);
            let secure = attr_string(f, "AXSubrole").as_deref() == Some("AXSecureTextField");
            !secure && (matches!(role.as_str(), "AXTextField" | "AXTextArea" | "AXSearchField" | "AXWebArea") || (role == "AXComboBox" && settable(f, "AXValue")))
        });
        let paste = in_text_field && match mode.as_str() {
            "type" => false,
            "paste" => true,
            _ => text.chars().count() >= 8,
        };
        if paste {
            let read = move || -> Option<String> { field.as_ref().and_then(|f| attr_string(f, "AXValue")) };
            let before = read();
            let landed = || match (&before, read()) {
                (Some(b), Some(now)) => Some(now != *b),
                _ => None,
            };
            match clipboard::paste_text(text, |chord| self.inject_keys(chord), landed) {
                Ok(()) => return Ok(()),
                Err(e) if e.to_string().contains("did not appear") => return Err(e),
                Err(e) => eprintln!("[paste unavailable ({e}); typing instead]"),
            }
        }
        type_keys(text)
    }

    fn inject_keys(&mut self, chord: &str) -> Result<()> {
        let chord = mac_chord(chord);
        let parts: Vec<String> = chord.split('+').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            bail!("empty key chord");
        }
        // Media and volume keys are system events on a Mac, not key codes.
        if parts.len() == 1 {
            match parts[0].as_str() {
                "volume_up" | "volumeup" | "volume_down" | "volumedown" => {
                    let (lvl, _) = self.volume()?;
                    let step = if parts[0].contains("up") { 0.0625 } else { -0.0625 };
                    return self.set_volume(Some((lvl + step).clamp(0.0, 1.0)), Some(false));
                }
                "volume_mute" | "mute" => {
                    let (_, muted) = self.volume()?;
                    return self.set_volume(None, Some(!muted));
                }
                "media_play_pause" | "playpause" | "media_next" | "nexttrack" | "media_prev" | "prevtrack" | "apps" | "menu" => {
                    bail!("the {} key is not available on macOS", parts[0]);
                }
                _ => {}
            }
        }
        let (mods, key) = parts.split_at(parts.len() - 1);
        let mut downs: Vec<(u16, u64)> = vec![];
        let mut flags = 0u64;
        for m in mods {
            let (code, f) = modifier(m).ok_or_else(|| anyhow!("unknown modifier {m:?}"))?;
            flags |= f;
            downs.push((code, flags));
        }
        let k = key[0].as_str();
        let main = if let Some((code, f)) = modifier(k) {
            // A lone modifier ("shift") is a tap of that key.
            flags |= f;
            code
        } else {
            keycode(k).ok_or_else(|| anyhow!("unknown key {k:?}"))?
        };
        let kf = flags | key_flags(main);
        for (code, f) in &downs {
            post(key_event(*code, true, *f))?;
        }
        let r = (|| {
            post(key_event(main, true, kf))?;
            // A short hold, like a real key press.
            std::thread::sleep(Duration::from_millis(12));
            post(key_event(main, false, kf))
        })();
        // Always release the modifiers, even after a kill, so none stays held down.
        let mut f = flags;
        for (code, _) in downs.iter().rev() {
            f &= !modifier_flag(*code);
            post_unchecked(key_event(*code, false, f));
        }
        r
    }

    fn click(&mut self, x: i32, y: i32) -> Result<()> {
        let (fx, fy) = (x as f64, y as f64);
        post(mouse_event(kCGEventMouseMoved, fx, fy, kCGMouseButtonLeft, 0))?;
        post(mouse_event(kCGEventLeftMouseDown, fx, fy, kCGMouseButtonLeft, 1))?;
        post(mouse_event(kCGEventLeftMouseUp, fx, fy, kCGMouseButtonLeft, 1))
    }

    fn pointer(&mut self, p: &Pointer) -> Result<()> {
        let buttons = |b: &str| -> Result<(u32, u32, u32, u32)> {
            Ok(match b {
                "" | "left" => (kCGEventLeftMouseDown, kCGEventLeftMouseUp, kCGEventLeftMouseDragged, kCGMouseButtonLeft),
                "right" => (kCGEventRightMouseDown, kCGEventRightMouseUp, kCGEventRightMouseDragged, kCGMouseButtonRight),
                "middle" => (kCGEventOtherMouseDown, kCGEventOtherMouseUp, kCGEventOtherMouseDragged, kCGMouseButtonCenter),
                other => bail!("unknown mouse button {other:?}"),
            })
        };
        match p {
            Pointer::Click { x, y, button, count } => {
                let (d, u, _, b) = buttons(button)?;
                let (fx, fy) = (*x as f64, *y as f64);
                post(mouse_event(kCGEventMouseMoved, fx, fy, b, 0))?;
                for i in 1..=(*count).clamp(1, 3) as i64 {
                    post(mouse_event(d, fx, fy, b, i))?;
                    post(mouse_event(u, fx, fy, b, i))?;
                }
                Ok(())
            }
            Pointer::Drag { from, to, button } => {
                let (d, u, drag, b) = buttons(button)?;
                let (fx, fy) = (from.0 as f64, from.1 as f64);
                post(mouse_event(kCGEventMouseMoved, fx, fy, b, 0))?;
                post(mouse_event(d, fx, fy, b, 1))?;
                std::thread::sleep(Duration::from_millis(40));
                // Many small moves: canvas apps track the path, not just the end point.
                let dist = (((to.0 - from.0).pow(2) + (to.1 - from.1).pow(2)) as f32).sqrt();
                let n = ((dist / 10.0) as i32).clamp(6, 60);
                let mut res = Ok(());
                for i in 1..=n {
                    let t = i as f64 / n as f64;
                    let (x, y) = (fx + (to.0 as f64 - fx) * t, fy + (to.1 as f64 - fy) * t);
                    res = post(mouse_event(drag, x, y, b, 1));
                    if res.is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(6));
                }
                std::thread::sleep(Duration::from_millis(30));
                // Always release the button, even after a kill, so no button stays held down.
                post_unchecked(mouse_event(u, to.0 as f64, to.1 as f64, b, 1));
                res
            }
            Pointer::Scroll { x, y, clicks } => {
                post(mouse_event(kCGEventMouseMoved, *x as f64, *y as f64, kCGMouseButtonLeft, 0))?;
                // Positive `clicks` scroll down; three lines per wheel click, like Windows.
                let lines = (-clicks * 3).clamp(-300, 300);
                post(unsafe { CGEventCreateScrollWheelEvent2(std::ptr::null(), kCGScrollEventUnitLine, 1, lines, 0, 0) })
            }
            Pointer::Hover { x, y } => post(mouse_event(kCGEventMouseMoved, *x as f64, *y as f64, kCGMouseButtonLeft, 0)),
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
        if kill::requested() {
            bail!("KILLED");
        }
        let app = browser.map(|b| match b.trim().to_lowercase().as_str() {
            "chrome" | "google chrome" => "Google Chrome",
            "edge" | "microsoft edge" => "Microsoft Edge",
            "firefox" | "mozilla firefox" => "Firefox",
            "brave" => "Brave Browser",
            "opera" => "Opera",
            "vivaldi" => "Vivaldi",
            "safari" => "Safari",
            "arc" => "Arc",
            _ => "",
        }).filter(|a| !a.is_empty());
        let ok = match app {
            Some(a) => open(&["-a", a, &url]).is_ok() || open(&[&url]).is_ok(),
            None => open(&[&url]).is_ok(),
        };
        kill::note_injected();
        if !ok {
            bail!("could not open {url}");
        }
        let browsers = ["Google Chrome", "Microsoft Edge", "Firefox", "Brave Browser", "Opera", "Vivaldi", "Safari", "Arc", "Comet", "Chromium"];
        let deadline = Instant::now() + Duration::from_millis(2500);
        std::thread::sleep(Duration::from_millis(150));
        while Instant::now() < deadline {
            let top = self.windows()?.into_iter().find(|w| match app {
                Some(a) => w.process == a,
                None => browsers.contains(&w.process.as_str()),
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
        for (root, clip, menus) in self.query_roots()? {
            if menus {
                continue;
            }
            for s in walk(&root, &QUERY_LIMITS, clip, false) {
                if s.secure || s.node.is_password {
                    continue;
                }
                if want_role.as_ref().is_some_and(|r| s.node.role != *r) {
                    continue;
                }
                if s.node.role == "document" {
                    continue; // document bodies are user content, not UI state
                }
                // Static text carries its text as its name: count it only when text is what was asked for.
                let v = if s.node.role == "text" && want_role.as_deref() == Some("text") { s.node.name.clone() } else { s.node.value.clone().unwrap_or_default() };
                if !v.is_empty() && re.is_match(&v) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn readable_count(&mut self, w: &WindowInfo) -> Result<usize> {
        self.enable_ax(w.pid, &w.process);
        let root = self.ax_window(w)?;
        let clip = frame_of(&root);
        Ok(walk(&root, &SNAPSHOT_LIMITS, clip, false).iter().skip(1).filter(|s| !s.node.offscreen && !s.node.name.trim().is_empty()).count())
    }

    fn count(&mut self, sel: &Selector) -> Result<usize> {
        match sel {
            Selector::Index(_) => Ok(1),
            Selector::Query { .. } => self.query_usable(sel),
        }
    }

    fn switch_to(&mut self, app: &str) -> Result<Option<WindowInfo>> {
        let al = app.trim().to_lowercase();
        let proc = alias(&al).map(|(_, p)| p.to_lowercase());
        let found = self.windows()?.into_iter().find(|w| {
            let p = w.process.to_lowercase();
            proc.as_deref() == Some(p.as_str())
                || p == al
                || w.title.to_lowercase().ends_with(&format!("- {al}"))
                || w.title.to_lowercase().ends_with(&format!("— {al}"))
                || w.title.to_lowercase() == al
        });
        if let Some(w) = &found {
            self.activate(w)?;
        }
        Ok(found)
    }

    fn set_window_state(&mut self, w: &WindowInfo, state: &str) -> Result<()> {
        if kill::requested() {
            bail!("KILLED");
        }
        let win = self.ax_window(w)?;
        match state {
            "minimize" => {
                set_attr(&win, "AXMinimized", cf_bool(true));
            }
            "restore" => {
                if attr_bool(&win, "AXMinimized") == Some(true) {
                    set_attr(&win, "AXMinimized", cf_bool(false));
                } else if attr_bool(&win, "AXFullScreen") == Some(true) {
                    set_attr(&win, "AXFullScreen", cf_bool(false));
                } else if let Some(r) = self.saved_frames.remove(&w.handle) {
                    set_frame(&win, r);
                }
            }
            "maximize" => {
                if attr_bool(&win, "AXMinimized") == Some(true) {
                    set_attr(&win, "AXMinimized", cf_bool(false));
                }
                let cur = frame_of(&win).unwrap_or_default();
                let (cx, cy) = cur.center();
                let target = self.usable_display_rect(cx, cy, w.pid);
                self.saved_frames.entry(w.handle).or_insert(cur);
                set_frame(&win, target);
            }
            other => bail!("unknown window state {other}"),
        }
        kill::note_injected();
        Ok(())
    }

    fn volume(&mut self) -> Result<(f32, bool)> {
        // "output volume:50, input volume:75, alert volume:100, output muted:false"
        let s = osascript("get volume settings")?;
        let field = |k: &str| s.split(',').map(str::trim).find_map(|p| p.strip_prefix(k)).map(|v| v.trim().to_string());
        let vol = field("output volume:").and_then(|v| v.parse::<f32>().ok()).ok_or_else(|| anyhow!("no output volume (no output device?)"))?;
        let muted = field("output muted:").map(|v| v == "true").unwrap_or(false);
        Ok((vol / 100.0, muted))
    }

    fn set_volume(&mut self, level: Option<f32>, mute: Option<bool>) -> Result<()> {
        if kill::requested() {
            bail!("KILLED");
        }
        if let Some(l) = level {
            osascript(&format!("set volume output volume {}", (l.clamp(0.0, 1.0) * 100.0).round() as i32))?;
        }
        if let Some(m) = mute {
            osascript(&format!("set volume output muted {m}"))?;
        }
        kill::note_injected();
        Ok(())
    }

    fn kill_requested(&mut self) -> bool {
        kill::requested()
    }

    fn capture(&mut self, w: &WindowInfo, max_edge: u32) -> Result<Shot> {
        shot::capture(w, max_edge)
    }

    fn set_background(&mut self, on: bool) {
        BACKGROUND.store(on, Ordering::SeqCst);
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

fn set_frame(win: &Cf, r: Rect) {
    let p = CGPoint { x: r.left as f64, y: r.top as f64 };
    let s = CGSize { width: (r.right - r.left) as f64, height: (r.bottom - r.top) as f64 };
    unsafe {
        if let Some(v) = Cf::own(AXValueCreate(kAXValueCGPointType, &p as *const _ as *const c_void)) {
            set_attr(win, "AXPosition", v.ptr());
        }
        if let Some(v) = Cf::own(AXValueCreate(kAXValueCGSizeType, &s as *const _ as *const c_void)) {
            set_attr(win, "AXSize", v.ptr());
        }
        // Moving first can be clamped by the old size near a screen edge: set the position again.
        if let Some(v) = Cf::own(AXValueCreate(kAXValueCGPointType, &p as *const _ as *const c_void)) {
            set_attr(win, "AXPosition", v.ptr());
        }
    }
}

/// The mouse position, in global points.
pub fn mouse_position() -> (i32, i32) {
    let p = MacPlatform::current_mouse();
    (p.x.round() as i32, p.y.round() as i32)
}

mod shot {
    //! Window screenshot with `screencapture -l <window id>` (needs Screen Recording permission),
    //! scaled down so its longer edge fits `max_edge`.
    use super::Shot;
    use crate::WindowInfo;
    use anyhow::{anyhow, bail, Context, Result};

    pub fn capture(w: &WindowInfo, max_edge: u32) -> Result<Shot> {
        if !super::screen_capture_allowed() {
            bail!("screenshots need Screen Recording permission: System Settings → Privacy & Security → Screen & System Audio Recording → turn bungeejump on");
        }
        let rect = super::cg_windows().into_iter().find(|c| c.id as isize == w.handle).map(|c| c.rect)
            .ok_or_else(|| anyhow!("window {:?} is not on screen", w.title))?;
        let (pw, ph) = (rect.right - rect.left, rect.bottom - rect.top);
        if pw <= 0 || ph <= 0 {
            bail!("window has no size");
        }
        let path = std::env::temp_dir().join(format!("bj-shot-{}-{}.png", std::process::id(), w.handle));
        let st = std::process::Command::new("/usr/sbin/screencapture")
            .args(["-x", "-o", "-t", "png", &format!("-l{}", w.handle)])
            .arg(&path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .context("screencapture")?;
        let bytes = std::fs::read(&path);
        let _ = std::fs::remove_file(&path);
        let bytes = bytes.map_err(|_| anyhow!("the window could not be captured"))?;
        if !st.success() {
            bail!("the window could not be captured");
        }
        let (src, sw, sh) = decode_rgb(&bytes)?;
        // Scale down (box filter) so the longer edge fits max_edge; never up.
        let s = (max_edge as f32 / sw.max(sh) as f32).min(1.0);
        let (ow, oh) = (((sw as f32 * s).round() as u32).max(1), ((sh as f32 * s).round() as u32).max(1));
        let mut rgb = vec![0u8; (ow * oh * 3) as usize];
        let (sw_i, sh_i) = (sw as i32, sh as i32);
        for oy in 0..oh {
            let y0 = (oy as f32 / s) as i32;
            let y1 = (((oy + 1) as f32 / s) as i32).clamp(y0 + 1, sh_i);
            for ox in 0..ow {
                let x0 = (ox as f32 / s) as i32;
                let x1 = (((ox + 1) as f32 / s) as i32).clamp(x0 + 1, sw_i);
                let (mut sr, mut sg, mut sb, mut n) = (0u32, 0u32, 0u32, 0u32);
                let sy = ((y1 - y0) / 4).max(1);
                let sx = ((x1 - x0) / 4).max(1);
                let mut y = y0;
                while y < y1 {
                    let mut x = x0;
                    while x < x1 {
                        let i = ((y * sw_i + x) * 3) as usize;
                        sr += src[i] as u32;
                        sg += src[i + 1] as u32;
                        sb += src[i + 2] as u32;
                        n += 1;
                        x += sx;
                    }
                    y += sy;
                }
                let o = ((oy * ow + ox) * 3) as usize;
                let n = n.max(1);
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
        // Screenshot pixels per screen point (a Retina capture has 2 px per point before scaling).
        let scale = ow as f32 / pw as f32;
        Ok(Shot { png, rect, scale, width: ow, height: oh })
    }

    /// Decode a PNG to 8-bit RGB.
    fn decode_rgb(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32)> {
        let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
        dec.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = dec.read_info().map_err(|e| anyhow!("png: {e}"))?;
        let mut buf = vec![0u8; reader.output_buffer_size().ok_or_else(|| anyhow!("png: image too large"))?];
        let info = reader.next_frame(&mut buf).map_err(|e| anyhow!("png: {e}"))?;
        let (w, h) = (info.width, info.height);
        let px = (w * h) as usize;
        let rgb = match info.color_type {
            png::ColorType::Rgb => buf[..px * 3].to_vec(),
            png::ColorType::Rgba => buf[..px * 4].chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect(),
            png::ColorType::Grayscale => buf[..px].iter().flat_map(|&g| [g, g, g]).collect(),
            png::ColorType::GrayscaleAlpha => buf[..px * 2].chunks_exact(2).flat_map(|c| [c[0], c[0], c[0]]).collect(),
            png::ColorType::Indexed => bail!("png: unexpected palette image"),
        };
        Ok((rgb, w, h))
    }
}

pub mod apps {
    //! Installed apps: the .app bundles in /Applications, /System/Applications (and Utilities),
    //! ~/Applications, plus one level of sub-folders. Read in a few milliseconds and cached for
    //! ten minutes.
    use crate::App;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    static INDEX: Mutex<Option<(Instant, Vec<App>)>> = Mutex::new(None);

    fn roots() -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = ["/Applications", "/Applications/Utilities", "/System/Applications", "/System/Applications/Utilities"]
            .iter()
            .map(PathBuf::from)
            .collect();
        if let Ok(h) = std::env::var("HOME") {
            v.push(Path::new(&h).join("Applications"));
        }
        v
    }

    fn scan() -> Vec<App> {
        let mut out: Vec<App> = vec![];
        let mut add = |p: &Path| {
            if let Some(name) = p.file_stem().and_then(|s| s.to_str()) {
                if !out.iter().any(|a| a.name == name) {
                    out.push(App { name: name.to_string(), id: p.to_string_lossy().into_owned() });
                }
            }
        };
        for root in roots() {
            let Ok(rd) = std::fs::read_dir(&root) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "app") {
                    add(&p);
                } else if p.is_dir() {
                    if let Ok(sub) = std::fs::read_dir(&p) {
                        for s in sub.flatten() {
                            let sp = s.path();
                            if sp.extension().is_some_and(|x| x == "app") {
                                add(&sp);
                            }
                        }
                    }
                }
            }
        }
        add(Path::new("/System/Library/CoreServices/Finder.app"));
        let junk = ["uninstall", "readme", "help", "documentation", "release notes", "license", "manual", "support"];
        out.retain(|a| !junk.iter().any(|j| a.name.to_lowercase().contains(j)));
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn all() -> Vec<App> {
        let mut ix = INDEX.lock().unwrap();
        if let Some((t, apps)) = ix.as_ref() {
            if t.elapsed() < Duration::from_secs(600) {
                return apps.clone();
            }
        }
        let apps = scan();
        *ix = Some((Instant::now(), apps.clone()));
        apps
    }

    /// The installed app this name means, if the match is sure.
    pub fn find(name: &str) -> Option<App> {
        let apps = all();
        let (n, sc) = crate::names::best(name, apps.iter().map(|a| a.name.as_str()))?;
        (sc >= crate::names::SURE).then(|| apps.iter().find(|a| a.name == n).cloned()).flatten()
    }
}

pub mod kill {
    //! Kill switch, takeover detection and the global hotkey, from one active CGEventTap on its
    //! own run-loop thread (the macOS counterpart of the Windows low-level hooks).
    //!
    //! * A *real* Esc (a key event without our injection tag) while a run is armed sets the kill
    //!   flag, which every injected event checks first; the Esc is swallowed.
    //! * With takeover on, real key presses in another app, and real clicks or scrolls outside
    //!   bungeejump's own windows, stop the run.
    //! * Control+Option+Space is the "listen now" hotkey; it is swallowed and delivered to the
    //!   senders registered with [`on_hotkey`].
    //!
    //! Creating an active tap needs Accessibility permission. Until it is granted the thread
    //! retries every two seconds, so granting it later works without a restart.
    use super::ffi::*;
    use crate::INJECT_TAG;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicU8, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::{Mutex, Once};

    static KILL: AtomicBool = AtomicBool::new(false);
    static TAKEOVER: AtomicBool = AtomicBool::new(false);
    static HOLD: AtomicBool = AtomicBool::new(false);
    /// Why the last kill happened: 0 none, 1 Esc, 2 requested (voice/button), 3 user took over.
    static REASON: AtomicU8 = AtomicU8::new(0);
    static ARMED: AtomicBool = AtomicBool::new(false);
    static KILL_AT_NS: AtomicU64 = AtomicU64::new(0);
    static LAST_INJECT_NS: AtomicU64 = AtomicU64::new(0);
    static INSTALL: Once = Once::new();
    static TAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
    static TAP_READY: AtomicBool = AtomicBool::new(false);
    static SWALLOW_ESC_UP: AtomicBool = AtomicBool::new(false);
    static SWALLOW_SPACE_UP: AtomicBool = AtomicBool::new(false);
    static HOTKEY: Mutex<Vec<Sender<()>>> = Mutex::new(Vec::new());

    const KC_ESCAPE: i64 = 53;
    const KC_SPACE: i64 = 49;

    /// Wall-clock nanoseconds since the Unix epoch, comparable across processes.
    pub fn now_ns() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)
    }

    fn fire(reason: u8) {
        if !KILL.load(Ordering::SeqCst) {
            KILL_AT_NS.store(now_ns(), Ordering::SeqCst);
            REASON.store(reason, Ordering::SeqCst);
            KILL.store(true, Ordering::SeqCst);
        }
    }

    fn takeover_live() -> bool {
        ARMED.load(Ordering::SeqCst) && TAKEOVER.load(Ordering::SeqCst) && !HOLD.load(Ordering::SeqCst)
    }

    /// Owner of the frontmost normal window (the app the user is typing into).
    fn front_pid() -> u32 {
        super::cg_windows().into_iter().find(|w| w.layer == 0 && w.alpha > 0.0).map(|w| w.pid).unwrap_or(0)
    }

    /// Owner of the topmost window under a point.
    fn pid_at(x: f64, y: f64) -> u32 {
        let (x, y) = (x.round() as i32, y.round() as i32);
        super::cg_windows()
            .into_iter()
            .find(|w| w.alpha > 0.0 && x >= w.rect.left && x < w.rect.right && y >= w.rect.top && y < w.rect.bottom)
            .map(|w| w.pid)
            .unwrap_or(0)
    }

    unsafe extern "C" fn callback(_proxy: *mut c_void, ty: u32, ev: CGEventRef, _info: *mut c_void) -> CGEventRef {
        if ty == kCGEventTapDisabledByTimeout || ty == kCGEventTapDisabledByUserInput {
            let t = TAP.load(Ordering::SeqCst);
            if !t.is_null() {
                CGEventTapEnable(t, true);
            }
            return ev;
        }
        if ev.is_null() {
            return ev;
        }
        let me = std::process::id();
        // Ours: tagged when posted, or posted by this process.
        let ours = CGEventGetIntegerValueField(ev, kCGEventSourceUserData) == INJECT_TAG as i64
            || CGEventGetIntegerValueField(ev, kCGEventSourceUnixProcessID) == me as i64;
        if ours {
            return ev;
        }
        match ty {
            kCGEventKeyDown | kCGEventKeyUp => {
                let code = CGEventGetIntegerValueField(ev, kCGKeyboardEventKeycode);
                let down = ty == kCGEventKeyDown;
                if code == KC_ESCAPE {
                    if down && ARMED.load(Ordering::SeqCst) {
                        fire(1);
                        // The Esc was meant for bungeejump: keep it from also closing a dialog in the app.
                        SWALLOW_ESC_UP.store(true, Ordering::SeqCst);
                        return std::ptr::null_mut();
                    }
                    if !down && SWALLOW_ESC_UP.swap(false, Ordering::SeqCst) {
                        return std::ptr::null_mut();
                    }
                }
                if code == KC_SPACE {
                    let f = CGEventGetFlags(ev);
                    let chord = f & kCGEventFlagMaskControl != 0 && f & kCGEventFlagMaskAlternate != 0 && f & kCGEventFlagMaskCommand == 0;
                    if down && chord {
                        let repeat = CGEventGetIntegerValueField(ev, kCGKeyboardEventAutorepeat) != 0;
                        let listeners = HOTKEY.lock().map(|mut v| {
                            if !repeat {
                                v.retain(|tx| tx.send(()).is_ok());
                            }
                            !v.is_empty()
                        });
                        if listeners.unwrap_or(false) {
                            SWALLOW_SPACE_UP.store(true, Ordering::SeqCst);
                            return std::ptr::null_mut();
                        }
                    }
                    if !down && SWALLOW_SPACE_UP.swap(false, Ordering::SeqCst) {
                        return std::ptr::null_mut();
                    }
                }
                if down && takeover_live() && front_pid() != me {
                    fire(3);
                }
            }
            kCGEventLeftMouseDown | kCGEventRightMouseDown | kCGEventOtherMouseDown | kCGEventScrollWheel => {
                if takeover_live() {
                    // Clicks on bungeejump's own window (Stop, Yes/No) are not a takeover.
                    let p = CGEventGetLocation(ev);
                    if pid_at(p.x, p.y) != me {
                        fire(3);
                    }
                }
            }
            _ => {}
        }
        ev
    }

    fn run_tap() {
        let mask: u64 = [kCGEventKeyDown, kCGEventKeyUp, kCGEventLeftMouseDown, kCGEventRightMouseDown, kCGEventOtherMouseDown, kCGEventScrollWheel]
            .iter()
            .fold(0u64, |m, t| m | (1u64 << t));
        let mut warned = false;
        loop {
            let tap = unsafe { CGEventTapCreate(kCGSessionEventTap, kCGHeadInsertEventTap, kCGEventTapOptionDefault, mask, callback, std::ptr::null_mut()) };
            if tap.is_null() {
                // No Accessibility permission yet: try again later.
                if !warned {
                    warned = true;
                    eprintln!("[warning: kill-switch event tap not installed yet (Accessibility not granted); Esc will not stop runs until it is]");
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
                continue;
            }
            unsafe {
                TAP.store(tap, Ordering::SeqCst);
                let src = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
                if src.is_null() {
                    CFMachPortInvalidate(tap);
                    CFRelease(tap as CFTypeRef);
                    TAP.store(std::ptr::null_mut(), Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    continue;
                }
                CFRunLoopAddSource(CFRunLoopGetCurrent(), src, kCFRunLoopCommonModes);
                CGEventTapEnable(tap, true);
                TAP_READY.store(true, Ordering::SeqCst);
                CFRunLoopRun();
            }
            // The run loop only returns if the tap's port died: build a new one.
            TAP_READY.store(false, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }

    pub fn install() {
        INSTALL.call_once(|| {
            let _ = std::thread::Builder::new().name("bj-kill-tap".into()).spawn(run_tap);
            let t0 = std::time::Instant::now();
            while !TAP_READY.load(Ordering::SeqCst) && t0.elapsed() < std::time::Duration::from_millis(500) {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        });
    }

    /// True once the event tap is running (Accessibility granted).
    pub fn installed() -> bool {
        TAP_READY.load(Ordering::SeqCst)
    }

    /// Deliver Control+Option+Space presses to `tx`.
    pub fn on_hotkey(tx: Sender<()>) {
        HOTKEY.lock().unwrap().push(tx);
        install();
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

    /// (time the real Esc was seen, time of the last injected event), both in Unix ns.
    pub fn stats() -> Option<(u64, u64)> {
        let k = KILL_AT_NS.load(Ordering::SeqCst);
        (k != 0).then(|| (k, LAST_INJECT_NS.load(Ordering::SeqCst)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_map_to_the_windows_vocabulary() {
        let r = Rect { left: 0, top: 0, right: 100, bottom: 20 };
        assert_eq!(role_name("AXButton", "", "", &r), "button");
        assert_eq!(role_name("AXTextField", "AXSecureTextField", "", &r), "edit");
        assert_eq!(role_name("AXRadioButton", "", "AXTabGroup", &r), "tabitem");
        assert_eq!(role_name("AXRow", "", "AXOutline", &r), "treeitem");
        assert_eq!(role_name("AXTextArea", "", "", &Rect { left: 0, top: 0, right: 400, bottom: 300 }), "document");
        assert_eq!(role_name("AXMenuBarItem", "", "", &r), "menuitem");
        assert_eq!(role_name("AXSomethingNew", "", "", &r), "somethingnew");
    }

    #[test]
    fn chords() {
        assert_eq!(modifier("ctrl").unwrap().0, KC_COMMAND);
        assert_eq!(modifier("macctrl").unwrap().0, KC_CONTROL);
        assert_eq!(keycode("a"), Some(0));
        assert_eq!(keycode("f5"), Some(96));
        assert_eq!(alias("notepad").unwrap().0, "TextEdit");
        assert_eq!(mac_chord("ctrl+tab"), "macctrl+tab");
        assert_eq!(mac_chord("ctrl+s"), "ctrl+s");
        assert_eq!(keycode("["), Some(33));
    }
}
