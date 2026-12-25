//! macOS Accessibility backend. Written from Apple's public AX docs.
//! Element ids are child-index paths from the app root, e.g. "0.2.1".
use deskhand_core::{Action, Button, Check, ErrorCode, Key, MenuItem, Mods, Named, Node, Outcome, Platform, Pointer, ScrollUnit};
#[cfg(target_os = "macos")]
use deskhand_core::{child_id, parse_path, snippet, Bounds, CapResult, Capability, Foreground, Image, ElementId, Event, EventKind, EventSink, FocusEvent, Spot, Subscription, UndoRecord, Verb};

/// Safety valve: stop walking after this many nodes (huge web views).
#[cfg(target_os = "macos")]
const MAX_NODES: usize = 2000;
#[cfg(target_os = "macos")]
const MAX_DEPTH: usize = 12;

pub struct MacPlatform;

#[cfg(target_os = "macos")]
std::thread_local! {
    static LAST_UNAVAILABLE: std::cell::RefCell<Option<(String, String)>> = const { std::cell::RefCell::new(None) };
}

#[cfg(target_os = "macos")]
pub(crate) fn note_unavailable(app: &str, detail: impl Into<String>) {
    LAST_UNAVAILABLE.with(|l| *l.borrow_mut() = Some((app.to_string(), detail.into())));
}

#[cfg(target_os = "macos")]
fn take_unavailable_detail(app: &str) -> Option<String> {
    LAST_UNAVAILABLE.with(|l| l.borrow_mut().take())
        .filter(|(a, _)| a.is_empty() || app.is_empty() || a == app)
        .map(|(_, d)| d)
}

/// What the hub may use without its lock (R5.5, F5). `MacPlatform` keeps no state, and every call here goes through the
/// accessibility API or an event posted to a process, which may be used from any thread, so a read or an action made through
/// this runs beside any other call.
#[cfg(target_os = "macos")]
struct MacLive;

#[cfg(target_os = "macos")]
impl deskhand_core::LiveSource for MacLive {
    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> { MacPlatform.tree_view(app, menus) }

    /// Whether the app answers one accessibility question at all. A hung app makes it wait the messaging timeout and then
    /// fail (`unavailable`). An app that is not running (`pid_of` finds none) or a missing permission is not a hang: those
    /// are left to the engine, which has always answered them.
    fn probe(&self, app: &str) -> Result<(), ErrorCode> {
        if !ax::trusted() { return Ok(()); }
        let Some(pid) = pid_of(app) else { return Ok(()) };
        let Some(root) = ax::app_root(pid) else { return Ok(()) };
        // only "cannot complete" is a hang; any other answer (no such attribute, not implemented) is the engine's to judge
        if ax::attr_status(&root, "AXRole") == ax::CANNOT_COMPLETE {
            note_unavailable(app, format!("{app} did not answer within the backend's time limit. It may be hung; try again or restart {app}."));
            Err(ErrorCode::Unavailable)
        } else {
            Ok(())
        }
    }

    /// An action is the same stateless call `MacPlatform::act` makes: an accessibility write or an event posted to the app's own
    /// process, so one app waiting on it (a hang) holds up no other app's call. The hub serialises actions on one app.
    fn can_act(&self, _app: &str) -> bool { true }
    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { Platform::act(&MacPlatform, app, action) }
    /// The note of a failed call is kept per thread, so it is taken on the thread that made the call (`HubActJob::fetch`).
    fn unavailable_detail(&self, app: &str) -> Option<String> { take_unavailable_detail(app) }

    // ---- the rest of the split (F5): quit, a typed secret, the front, and the requests `capability` carries. All of them are the same
    // stateless calls `MacPlatform` makes under the lock: an accessibility call, an event posted to a process, a window-server request, the
    // pasteboard or `NSWorkspace`, each of which may be used from any thread (a call that waits on a hung app waits on its own thread).
    fn can_quit(&self, _app: &str) -> bool { true }
    fn quit(&self, app: &str, host_pids: &[u32]) -> Result<Outcome, ErrorCode> { Platform::quit(&MacPlatform, app, host_pids) }
    fn can_type_secret(&self, _app: &str) -> bool { true }
    fn type_secret(&self, app: &str, secret: &deskhand_core::Secret) -> Result<Outcome, ErrorCode> { Platform::type_secret(&MacPlatform, app, secret) }
    fn foreground(&self, app: &str, action: &Action) -> Foreground { Platform::foreground(&MacPlatform, app, action) }
    /// What moves the front or sends to whichever app is in front: activating, launching to the front, quitting (the system hands the
    /// front to another app), and every action that only works with its app in front (a pointer action, a `cmd` chord). Each of those
    /// is taken one at a time across all apps; a plain write, a key without `cmd` or a press is not.
    fn uses_front(&self, app: &str, action: &Action) -> bool {
        action.wants_front() || matches!(action, Action::Quit) || Platform::foreground(&MacPlatform, app, action) != Foreground::NotNeeded
    }
    fn picker_page(&self, app: &str, picker_id: &str) -> deskhand_core::PickerPage { picker::page_of(app, picker_id) }
    fn can_capability(&self, _req: &deskhand_core::Capability) -> bool { true }
    fn capability(&self, req: &deskhand_core::Capability) -> Result<deskhand_core::CapResult, ErrorCode> { Platform::capability(&MacPlatform, req) }
    /// Listing the apps runs `lsappinfo` (a child process) and reads `NSWorkspace`: neither needs the hub, and a slow one holds up no one.
    fn can_list_apps(&self) -> bool { true }
    fn apps(&self) -> Result<Vec<String>, ErrorCode> { Platform::apps(&MacPlatform) }
    fn app_infos(&self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> { Platform::app_infos(&MacPlatform) }
    /// Starting a watch creates the app's observer on its own thread and waits up to 5 s for it (a hung app makes it wait them all).
    fn can_subscribe(&self, _app: &str) -> bool { true }
    fn subscribe(&self, app: &str, sink: deskhand_core::EventSink) -> Result<deskhand_core::Subscription, ErrorCode> { Platform::subscribe(&MacPlatform, app, sink) }
}

// ---- wave4/ocr: text read from a window picture with Vision ----
#[cfg(target_os = "macos")]
mod ocr;
pub mod indicator;
// ---- end wave4/ocr ----
// native Open panels: `file_picker_state` and `file_picker_choose`
mod picker;
mod displays;
// ---- wave3/windows: list, raise, move, resize, minimize, restore, close and full-screen a window ----
#[cfg(target_os = "macos")]
mod windows;
// ---- end wave3/windows ----

/// A screen rectangle, for deciding what is scrolled out of view.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect { x: f64, y: f64, w: f64, h: f64 }

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl Rect {
    fn has_area(&self) -> bool { self.w > 0.0 && self.h > 0.0 }

    /// Whether the point is inside (left and top edges count, right and bottom do not, as on screen).
    fn contains(&self, x: f64, y: f64) -> bool { x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h }

    /// Whether the two overlap by more than an edge.
    fn overlaps(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }

    fn intersection(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = ((self.x + self.w).min(o.x + o.w), (self.y + self.h).min(o.y + o.h));
        Rect { x, y, w: (r - x).max(0.0), h: (b - y).max(0.0) }
    }
}

/// Roles whose own frame is the visible viewport of what they hold (a scroll area, not the list inside it,
/// whose frame is its full content height).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const CLIPPING: [&str; 1] = ["AXScrollArea"];

/// Roles that hold rows and can say which ones are on screen (`AXVisibleRows`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const ROW_LISTS: [&str; 3] = ["AXOutline", "AXTable", "AXList"];

/// Which children of a long list to read: the visible rows and the header, by their index in the full
/// children list (path ids keep naming the real position), in that order, and how many were left out.
/// Columns and rows scrolled out of view are what is left out. `None` means "read them all": the list
/// said nothing about visible rows, or all of them are visible.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn visible_children(total: usize, visible: &[usize], header: Option<usize>) -> Option<(Vec<usize>, usize)> {
    if visible.is_empty() || visible.len() >= total { return None; }
    let mut keep: Vec<usize> = visible.iter().copied().chain(header).filter(|i| *i < total).collect();
    keep.sort_unstable();
    keep.dedup();
    let hidden = total - keep.len();
    Some((keep, hidden))
}

/// Whether an element is scrolled out of view: it has a real frame, there is a visible area to compare
/// with, and the two do not overlap. An element with no frame, or a zero-size one (web content overflows
/// zero-size wrappers), is never judged off-screen.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn off_screen(frame: Option<Rect>, clip: Option<Rect>) -> bool {
    matches!((frame, clip), (Some(f), Some(c)) if f.has_area() && !f.overlaps(&c))
}

/// The visible area for the children of an element: the window's own frame, narrowed by every scroll
/// area on the way down.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn clip_for_children(depth: usize, role: &str, frame: Option<Rect>, clip: Option<Rect>) -> Option<Rect> {
    let Some(f) = frame.filter(Rect::has_area) else { return clip };
    if depth == 1 || CLIPPING.contains(&role) {
        Some(clip.map_or(f, |c| c.intersection(&f)))
    } else {
        clip
    }
}

/// What an attribute value looked like before we turned it into text.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq)]
enum RawValue {
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
}

/// The text a person would call an element by: its title, else its description (many buttons,
/// images and groups are labelled only by `AXDescription`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn pick_label(title: Option<String>, description: Option<String>) -> String {
    [title, description].into_iter().flatten().find(|t| !t.is_empty()).unwrap_or_default()
}

/// A password field: its value is never read out, and nothing is typed into it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_secure(role: &str, subrole: Option<&str>) -> bool {
    subrole == Some("AXSecureTextField") || role == "AXSecureTextField"
}

/// Roles whose numeric `AXValue` is noise (scroll positions, ruler ticks), not state.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const NUMERIC_NOISE: [&str; 3] = ["AXScrollBar", "AXValueIndicator", "AXRulerMarker"];

/// Roles whose value changes when they are pressed, so a press can be checked by reading it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const TOGGLES: [&str; 4] = ["AXCheckBox", "AXRadioButton", "AXSwitch", "AXDisclosureTriangle"];

/// The value to show for an element, or `None`. Text is shown as is; numbers (checkbox 0/1, sliders)
/// as plain numbers except where they are noise; a password's value is never shown.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn value_text(role: &str, subrole: Option<&str>, raw: Option<RawValue>) -> Option<String> {
    if is_secure(role, subrole) { return None; }
    match raw? {
        RawValue::Text(t) => (!t.is_empty()).then_some(t),
        _ if NUMERIC_NOISE.contains(&role) => None,
        RawValue::Int(n) => Some(n.to_string()),
        RawValue::Float(f) => Some(format!("{f:.3}").trim_end_matches('0').trim_end_matches('.').to_string()),
        RawValue::Bool(b) => Some(if b { "1" } else { "0" }.to_string()),
    }
}

#[cfg(target_os = "macos")]
mod ax {
    use core_foundation::array::CFArray;
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::string::CFString;
    use std::ffi::c_void;
    use std::os::raw::c_int;

    type Ref = *const c_void;

    thread_local! {
        static COUNTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn count_call() {
        if COUNTING.with(|c| c.get()) {
            super::ax_call_counter().inc();
        }
    }

    /// Run `f` while counting every AX call made on this thread into `ax_call_counter()`.
    pub fn count_tree_calls<T>(f: impl FnOnce() -> T) -> T {
        struct Reset(bool);
        impl Drop for Reset {
            fn drop(&mut self) { COUNTING.with(|c| c.set(self.0)); }
        }
        let prev = COUNTING.with(|c| c.replace(true));
        let _reset = Reset(prev);
        f()
    }

    #[repr(C)]
    struct ProcessSerialNumber { high: u32, low: u32 }

    /// Pid of the frontmost app, from the same Launch Services record `lsappinfo front` prints, in about
    /// 0.2 ms and with no subprocess. (The classic Process Manager call: deprecated, still the one that is
    /// always right. The system-wide accessibility read of the focused app fails for Electron apps, and the
    /// topmost window is the wrong answer when the front app has no window on this Space.)
    pub fn front_pid() -> Option<i32> {
        let mut psn = ProcessSerialNumber { high: 0, low: 0 };
        let mut pid: c_int = 0;
        // SAFETY: both calls only write into the values we pass.
        let ok = unsafe { GetFrontProcess(&mut psn) == 0 && GetProcessPID(&psn, &mut pid) == 0 };
        (ok && pid > 0).then_some(pid)
    }
    pub type ObserverCallback = extern "C" fn(observer: Ref, element: Ref, notification: Ref, refcon: *mut c_void);
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXUIElementCreateApplication(pid: c_int) -> Ref;
        fn GetFrontProcess(psn: *mut ProcessSerialNumber) -> i32;
        fn GetProcessPID(psn: *const ProcessSerialNumber, pid: *mut c_int) -> i32;
        fn AXUIElementSetMessagingTimeout(el: Ref, seconds: f32) -> i32;
        fn AXUIElementCopyMultipleAttributeValues(el: Ref, names: Ref, options: u32, values: *mut Ref) -> i32;
        fn AXValueGetTypeID() -> usize;
        fn AXValueGetType(v: Ref) -> u32;
        fn AXValueCreate(kind: u32, value: *const c_void) -> Ref;
        fn AXValueGetValue(v: Ref, kind: u32, out: *mut c_void) -> bool;
        fn AXUIElementCopyAttributeValue(el: Ref, attr: Ref, out: *mut Ref) -> i32;
        fn AXUIElementSetAttributeValue(el: Ref, attr: Ref, val: Ref) -> i32;
        fn AXUIElementIsAttributeSettable(el: Ref, attr: Ref, settable: *mut u8) -> i32;
        fn AXUIElementPerformAction(el: Ref, action: Ref) -> i32;
        fn AXUIElementCopyElementAtPosition(app: Ref, x: f32, y: f32, out: *mut Ref) -> i32;
        fn AXObserverCreate(pid: c_int, cb: ObserverCallback, out: *mut Ref) -> i32;
        fn AXObserverAddNotification(observer: Ref, el: Ref, notification: Ref, refcon: *mut c_void) -> i32;
        fn AXObserverGetRunLoopSource(observer: Ref) -> Ref;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
        fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
        fn CGEventSourceCreate(state: i32) -> Ref;
        fn CGEventCreateKeyboardEvent(source: Ref, keycode: u16, down: bool) -> Ref;
        fn CGEventSetFlags(event: Ref, flags: u64);
        fn CGEventKeyboardSetUnicodeString(event: Ref, len: usize, s: *const u16);
        fn CGEventPostToPid(pid: c_int, event: Ref);
        fn CGEventCreateMouseEvent(source: Ref, mouse_type: u32, position: CgPoint, button: u32) -> Ref;
        fn CGEventCreateScrollWheelEvent2(source: Ref, units: u32, wheel_count: u32, w1: i32, w2: i32, w3: i32) -> Ref;
        fn CGEventSetLocation(event: Ref, location: CgPoint);
        fn CGEventSetIntegerValueField(event: Ref, field: u32, value: i64);
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct CgPoint { pub x: f64, pub y: f64 }

    /// One mouse event delivered to a process (not through the window server and not to the real cursor).
    /// `kind` is a CGEventType (see `mouse_type`). The modifier flags are cleared, so a key the person
    /// happens to be holding cannot turn a click into a shift-click. Returns false if it could not be made.
    pub fn post_mouse(pid: i32, kind: u32, button: u32, x: f64, y: f64, click_state: i64) -> bool {
        const HID_SYSTEM_STATE: i32 = 1;
        const CLICK_STATE_FIELD: u32 = 1; // kCGMouseEventClickState
        // SAFETY: every ref comes from a Create call and is released by the wrapper.
        unsafe {
            let src = CGEventSourceCreate(HID_SYSTEM_STATE);
            let src = if src.is_null() { None } else { Some(CFType::wrap_under_create_rule(src)) };
            let sref = src.as_ref().map_or(std::ptr::null(), |s| s.as_CFTypeRef());
            let ev = CGEventCreateMouseEvent(sref, kind, CgPoint { x, y }, button);
            if ev.is_null() { return false; }
            let ev = CFType::wrap_under_create_rule(ev);
            CGEventSetFlags(ev.as_CFTypeRef(), 0);
            CGEventSetIntegerValueField(ev.as_CFTypeRef(), CLICK_STATE_FIELD, click_state);
            CGEventPostToPid(pid, ev.as_CFTypeRef());
        }
        true
    }

    /// One scroll-wheel event at a screen point, delivered to a process. `units` is 0 for pixels, 1 for
    /// lines; `w1` is the vertical wheel and `w2` the horizontal one, in the CG sign convention.
    pub fn post_scroll(pid: i32, units: u32, w1: i32, w2: i32, x: f64, y: f64) -> bool {
        const HID_SYSTEM_STATE: i32 = 1;
        // SAFETY: as in `post_mouse`.
        unsafe {
            let src = CGEventSourceCreate(HID_SYSTEM_STATE);
            let src = if src.is_null() { None } else { Some(CFType::wrap_under_create_rule(src)) };
            let sref = src.as_ref().map_or(std::ptr::null(), |s| s.as_CFTypeRef());
            let ev = CGEventCreateScrollWheelEvent2(sref, units, 2, w1, w2, 0);
            if ev.is_null() { return false; }
            let ev = CFType::wrap_under_create_rule(ev);
            CGEventSetFlags(ev.as_CFTypeRef(), 0);
            CGEventSetLocation(ev.as_CFTypeRef(), CgPoint { x, y });
            CGEventPostToPid(pid, ev.as_CFTypeRef());
        }
        true
    }

    /// The deepest element at a screen point in an app (the app root is `root`).
    pub fn element_at(root: &CFType, x: f64, y: f64) -> Option<CFType> {
        count_call();
        let mut out: Ref = std::ptr::null();
        // SAFETY: the call only writes an owned element into `out`.
        let err = unsafe { AXUIElementCopyElementAtPosition(root.as_CFTypeRef(), x as f32, y as f32, &mut out) };
        if err != 0 || out.is_null() { return None; }
        Some(unsafe { CFType::wrap_under_create_rule(out) })
    }

    /// One key press (down then up) delivered to a process, not to whoever is in front. `unicode` makes the
    /// event type exactly those characters whatever the keyboard layout; otherwise `keycode` is pressed.
    /// Returns false if the event could not be made.
    pub fn post_key(pid: i32, keycode: u16, flags: u64, unicode: Option<&[u16]>) -> bool {
        const HID_SYSTEM_STATE: i32 = 1;
        // SAFETY: every ref comes from a Create call and is released by the wrapper; the string buffer
        // outlives the calls that read it.
        unsafe {
            let src = CGEventSourceCreate(HID_SYSTEM_STATE);
            let src = if src.is_null() { None } else { Some(CFType::wrap_under_create_rule(src)) };
            let sref = src.as_ref().map_or(std::ptr::null(), |s| s.as_CFTypeRef());
            for down in [true, false] {
                let ev = CGEventCreateKeyboardEvent(sref, keycode, down);
                if ev.is_null() { return false; }
                let ev = CFType::wrap_under_create_rule(ev);
                CGEventSetFlags(ev.as_CFTypeRef(), flags);
                if let Some(u) = unicode { CGEventKeyboardSetUnicodeString(ev.as_CFTypeRef(), u.len(), u.as_ptr()); }
                CGEventPostToPid(pid, ev.as_CFTypeRef());
            }
        }
        true
    }

    /// The selection of a text element as (location, length) in UTF-16 units.
    pub fn selected_range(el: &CFType) -> Option<(usize, usize)> {
        #[repr(C)] #[derive(Default)] struct Range { location: isize, length: isize }
        const CF_RANGE: u32 = 4;
        let v = attr(el, "AXSelectedTextRange")?;
        let mut r = Range::default();
        // SAFETY: `v` is a live AXValue and `r` has the layout of a CFRange.
        let ok = unsafe { AXValueGetValue(v.as_CFTypeRef(), CF_RANGE, &mut r as *mut Range as *mut c_void) };
        (ok && r.location >= 0 && r.length >= 0).then_some((r.location as usize, r.length as usize))
    }

    /// Seconds since the user last touched the keyboard or mouse (any input event, as the hardware
    /// reports it). Accessibility actions are not input events and do not reset it: measured, 0 resets
    /// in 12 actions against 0 in 12 samples with no action.
    pub fn user_idle_secs() -> Option<f64> {
        const HID_SYSTEM_STATE: i32 = 1;
        const ANY_INPUT_EVENT: u32 = u32::MAX;
        let s = unsafe { CGEventSourceSecondsSinceLastEventType(HID_SYSTEM_STATE, ANY_INPUT_EVENT) };
        (s.is_finite() && s >= 0.0).then_some(s)
    }

    /// Whether Escape is physically down right now (virtual key 0x35), as the HID system state reports it.
    /// A poll of a key's state, not an event tap: nothing is listened to, and no event is generated.
    pub fn escape_down() -> bool {
        const HID_SYSTEM_STATE: i32 = 1;
        const KVK_ESCAPE: u16 = 0x35;
        unsafe { CGEventSourceKeyState(HID_SYSTEM_STATE, KVK_ESCAPE) }
    }

    /// Set a numeric attribute (a scroll bar's position, for one).
    pub fn set_f64(el: &CFType, name: &str, v: f64) -> bool {
        count_call();
        use core_foundation::number::CFNumber;
        let key = CFString::new(name);
        let val = CFNumber::from(v);
        unsafe { AXUIElementSetAttributeValue(el.as_CFTypeRef(), key.as_CFTypeRef(), val.as_CFTypeRef()) == 0 }
    }

    pub fn f64_attr(el: &CFType, name: &str) -> Option<f64> {
        use core_foundation::number::CFNumber;
        attr(el, name)?.downcast_into::<CFNumber>()?.to_f64()
    }

    pub fn set_bool(el: &CFType, name: &str, v: bool) -> bool {
        count_call();
        use core_foundation::boolean::CFBoolean;
        let key = CFString::new(name);
        let val = if v { CFBoolean::true_value() } else { CFBoolean::false_value() };
        unsafe { AXUIElementSetAttributeValue(el.as_CFTypeRef(), key.as_CFTypeRef(), val.as_CFTypeRef()) == 0 }
    }

    // ---- wave3/windows ----
    /// A window's place and size as (x, y, width, height), in screen points.
    pub fn frame_of(el: &CFType) -> Option<(f64, f64, f64, f64)> {
        let (x, y) = pair(&attr(el, "AXPosition"), 1)?;
        let (w, h) = pair(&attr(el, "AXSize"), 2)?;
        Some((x, y, w, h))
    }

    /// Write a point (`kind` 1, `AXPosition`) or a size (`kind` 2, `AXSize`). True when the app accepted it.
    pub fn set_pair(el: &CFType, name: &str, kind: u32, a: f64, b: f64) -> bool {
        let v = [a, b];
        // SAFETY: `v` holds the two doubles a CGPoint or CGSize is made of; the value made from it is released by the wrapper.
        let made = unsafe { AXValueCreate(kind, v.as_ptr().cast()) };
        if made.is_null() { return false; }
        let made = unsafe { CFType::wrap_under_create_rule(made) };
        let key = CFString::new(name);
        count_call();
        unsafe { AXUIElementSetAttributeValue(el.as_CFTypeRef(), key.as_CFTypeRef(), made.as_CFTypeRef()) == 0 }
    }
    // ---- end wave3/windows ----

    pub fn trusted() -> bool { unsafe { AXIsProcessTrusted() } }
    pub fn screen_recording() -> bool { unsafe { CGPreflightScreenCaptureAccess() } }

    /// How long one AX call may wait for an app that does not answer. The system default is about six
    /// seconds per call, and a tree read makes hundreds of calls, so a hung app would stall for minutes.
    pub const MESSAGING_TIMEOUT_SECS: f32 = 2.0;

    pub fn app_root(pid: i32) -> Option<CFType> {
        let r = unsafe { AXUIElementCreateApplication(pid) };
        if r.is_null() { return None; }
        // Set on the application element, this applies to every element reached from it.
        unsafe { AXUIElementSetMessagingTimeout(r, MESSAGING_TIMEOUT_SECS) };
        Some(unsafe { CFType::wrap_under_create_rule(r) })
    }

    /// An attribute that holds a number, text or boolean, as what it is.
    pub fn raw_value(v: &CFType) -> Option<super::RawValue> {
        use super::RawValue;
        use core_foundation::boolean::CFBoolean;
        use core_foundation::number::CFNumber;
        if let Some(s) = v.downcast::<CFString>() { return Some(RawValue::Text(s.to_string())); }
        if let Some(b) = v.downcast::<CFBoolean>() { return Some(RawValue::Bool(b.into())); }
        if let Some(n) = v.downcast::<CFNumber>() {
            return n.to_i64().map(RawValue::Int).or_else(|| n.to_f64().map(RawValue::Float));
        }
        None
    }

    /// What the tree needs to know about one element, read in one cross-process call instead of one
    /// per attribute.
    pub struct Facts {
        pub role: String,
        pub subrole: Option<String>,
        pub title: Option<String>,
        pub description: Option<String>,
        pub value: Option<super::RawValue>,
        pub children: Vec<CFType>,
        pub frame: Option<super::Rect>,
        /// A row the app reports selected (`AXSelected`): what a recipe checks before acting on "the selected item".
        /// Read for rows only.
        pub selected: bool,
    }

    /// `AXSelected` is last: it rides in the same batch read, and a one-by-one read skips it for anything but a row.
    const FACT_ATTRS: [&str; 9] = ["AXRole", "AXSubrole", "AXTitle", "AXDescription", "AXValue", "AXChildren", "AXPosition", "AXSize", "AXSelected"];

    /// A point or size stored in an `AXValue` (kAXValueCGPointType = 1, kAXValueCGSizeType = 2).
    fn pair(v: &Option<CFType>, kind: u32) -> Option<(f64, f64)> {
        let v = v.as_ref()?;
        if v.type_of() != unsafe { AXValueGetTypeID() } { return None; }
        let mut out = [0f64; 2];
        unsafe { AXValueGetValue(v.as_CFTypeRef(), kind, out.as_mut_ptr().cast()) }.then_some((out[0], out[1]))
    }

    /// An attribute the element lacks comes back as an `AXValue` holding an error, not as null.
    fn is_ax_error(v: &CFType) -> bool {
        const AX_ERROR: u32 = 5;
        v.type_of() == unsafe { AXValueGetTypeID() } && unsafe { AXValueGetType(v.as_CFTypeRef()) } == AX_ERROR
    }

    /// Several attributes in one cross-process call, in the order asked; one the element lacks is `None`.
    pub fn multi(el: &CFType, names: &[&str]) -> Vec<Option<CFType>> {
        count_call();
        let keys: Vec<CFString> = names.iter().map(|n| CFString::new(n)).collect();
        let arr = CFArray::from_CFTypes(&keys);
        let mut out: Ref = std::ptr::null();
        let err = unsafe { AXUIElementCopyMultipleAttributeValues(el.as_CFTypeRef(), arr.as_CFTypeRef(), 0, &mut out) };
        if err == 0 && !out.is_null() {
            let a = unsafe { CFArray::<*const c_void>::wrap_under_create_rule(out as _) };
            if a.len() as usize == names.len() {
                return (0..names.len()).map(|i| a.get(i as _).map(|p| unsafe { CFType::wrap_under_get_rule(*p) }).filter(|v| !is_ax_error(v))).collect();
            }
        }
        names.iter().map(|n| attr(el, n)).collect() // the app refuses batch reads: one read per attribute
    }

    pub fn facts(el: &CFType) -> Facts {
        count_call();
        let names: Vec<CFString> = FACT_ATTRS.iter().map(|n| CFString::new(n)).collect();
        let arr = CFArray::from_CFTypes(&names);
        let mut out: Ref = std::ptr::null();
        let err = unsafe { AXUIElementCopyMultipleAttributeValues(el.as_CFTypeRef(), arr.as_CFTypeRef(), 0, &mut out) };
        let mut got: Vec<Option<CFType>> = vec![None; FACT_ATTRS.len()];
        if err == 0 && !out.is_null() {
            let a = unsafe { CFArray::<*const c_void>::wrap_under_create_rule(out as _) };
            if a.len() as usize == FACT_ATTRS.len() {
                for (i, slot) in got.iter_mut().enumerate() {
                    let item = a.get(i as _).map(|p| unsafe { CFType::wrap_under_get_rule(*p) });
                    *slot = item.filter(|v| !is_ax_error(v));
                }
            }
        } else {
            // the app refuses batch reads: one read per attribute, as before (and AXSelected only for a row)
            for (i, slot) in got.iter_mut().enumerate().take(FACT_ATTRS.len() - 1) { *slot = attr(el, FACT_ATTRS[i]); }
        }
        let text = |v: &Option<CFType>| v.as_ref().and_then(|v| v.downcast::<CFString>()).map(|s| s.to_string());
        let is_row = text(&got[0]).as_deref() == Some("AXRow");
        if is_row && got[8].is_none() { got[8] = attr(el, "AXSelected"); }
        let selected = is_row && got[8].as_ref().and_then(|v| v.downcast::<core_foundation::boolean::CFBoolean>()).map(bool::from) == Some(true);
        let mut children: Vec<CFType> = got[5].as_ref().and_then(|v| v.downcast::<CFArray>()).map(|a| {
            (0..a.len()).filter_map(|i| a.get(i).map(|p| unsafe { CFType::wrap_under_get_rule(*p) })).collect()
        }).unwrap_or_default();
        if text(&got[0]).as_deref() == Some("AXApplication") { with_cold_window(el, &mut children); }
        Facts {
            role: text(&got[0]).unwrap_or_default(),
            subrole: text(&got[1]),
            title: text(&got[2]),
            description: text(&got[3]),
            value: got[4].as_ref().and_then(raw_value),
            children,
            frame: pair(&got[6], 1).zip(pair(&got[7], 2)).map(|((x, y), (w, h))| super::Rect { x, y, w, h }),
            selected,
        }
    }

    /// For a list or table: its visible rows and its header, by their position among `children`.
    /// Equality of two accessibility elements is a comparison inside this process (no call to the app), so
    /// mapping the few visible rows back to their index in a list of thousands is cheap.
    pub fn visible_row_indexes(el: &CFType, children: &[CFType]) -> Option<(Vec<usize>, Option<usize>)> {
        count_call();
        let names = [CFString::new("AXVisibleRows"), CFString::new("AXHeader")];
        let arr = CFArray::from_CFTypes(&names);
        let mut out: Ref = std::ptr::null();
        let err = unsafe { AXUIElementCopyMultipleAttributeValues(el.as_CFTypeRef(), arr.as_CFTypeRef(), 0, &mut out) };
        if err != 0 || out.is_null() { return None; }
        let a = unsafe { CFArray::<*const c_void>::wrap_under_create_rule(out as _) };
        if a.len() != 2 { return None; }
        let item = |i: isize| a.get(i).map(|p| unsafe { CFType::wrap_under_get_rule(*p) }).filter(|v| !is_ax_error(v));
        let rows: Vec<CFType> = item(0)?.downcast::<CFArray>()
            .map(|r| (0..r.len()).filter_map(|i| r.get(i).map(|p| unsafe { CFType::wrap_under_get_rule(*p) })).collect())?;
        let header = item(1);
        let mut idx = Vec::with_capacity(rows.len());
        let mut left = rows.len();
        for (i, c) in children.iter().enumerate() {
            if left == 0 { break; }
            if rows.iter().any(|r| r == c) { idx.push(i); left -= 1; }
        }
        let header_idx = header.and_then(|h| children.iter().position(|c| *c == h));
        Some((idx, header_idx))
    }

    /// Put the caret at the end of a text element (a zero-length selection at `at` UTF-16 units).
    pub fn select_end(el: &CFType, at: isize) -> bool { select_range(el, at, 0) }

    /// Select `length` UTF-16 units from `location` in a text element.
    pub fn select_range(el: &CFType, location: isize, length: isize) -> bool {
        #[repr(C)] struct Range { location: isize, length: isize }
        const CF_RANGE: u32 = 4;
        let r = Range { location, length };
        let v = unsafe { AXValueCreate(CF_RANGE, &r as *const Range as *const c_void) };
        if v.is_null() { return false; }
        let v = unsafe { CFType::wrap_under_create_rule(v) };
        let key = CFString::new("AXSelectedTextRange");
        count_call();
        unsafe { AXUIElementSetAttributeValue(el.as_CFTypeRef(), key.as_CFTypeRef(), v.as_CFTypeRef()) == 0 }
    }

    pub fn attr(el: &CFType, name: &str) -> Option<CFType> {
        count_call();
        let key = CFString::new(name);
        let mut out: Ref = std::ptr::null();
        let err = unsafe {
            AXUIElementCopyAttributeValue(el.as_CFTypeRef(), key.as_CFTypeRef(), &mut out)
        };
        if err != 0 || out.is_null() { None } else { Some(unsafe { CFType::wrap_under_create_rule(out) }) }
    }

    /// `kAXErrorCannotComplete`: messaging the app failed, or it is busy or unresponsive (a call that waited out the messaging timeout).
    pub const CANNOT_COMPLETE: i32 = -25204;

    /// The error code of reading an attribute (0 = fine), and nothing else: for telling "the app does not answer" from "there is no such attribute".
    pub fn attr_status(el: &CFType, name: &str) -> i32 {
        count_call();
        let key = CFString::new(name);
        let mut out: Ref = std::ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(el.as_CFTypeRef(), key.as_CFTypeRef(), &mut out) };
        if !out.is_null() { drop(unsafe { CFType::wrap_under_create_rule(out) }); }
        err
    }

    pub fn string_attr(el: &CFType, name: &str) -> Option<String> {
        attr(el, name)?.downcast_into::<CFString>().map(|s| s.to_string())
    }

    pub fn children(el: &CFType) -> Vec<CFType> {
        let mut kids: Vec<CFType> = match attr(el, "AXChildren").and_then(|v| v.downcast_into::<CFArray>()) {
            Some(a) => (0..a.len()).filter_map(|i| a.get(i).map(|p| unsafe { CFType::wrap_under_get_rule(*p) })).collect(),
            None => vec![],
        };
        if string_attr(el, "AXRole").as_deref() == Some("AXApplication") { with_cold_window(el, &mut kids); }
        kids
    }

    /// An app that was started in the background and has never been in front can answer with its menu bar and no windows, in both
    /// `AXChildren` and `AXWindows`, while it still names its `AXMainWindow`. That window is the app's one usable window, so it is
    /// listed (once, after the other children, so every other child keeps its place).
    pub fn with_cold_window(app: &CFType, kids: &mut Vec<CFType>) {
        let has_window = kids.iter().any(|k| string_attr(k, "AXRole").as_deref() == Some("AXWindow"));
        if has_window { return; }
        let listed = attr(app, "AXWindows").and_then(|v| v.downcast_into::<CFArray>()).is_some_and(|a| !a.is_empty());
        if listed { return; }
        if let Some(main) = attr(app, "AXMainWindow") {
            if string_attr(&main, "AXRole").as_deref() == Some("AXWindow") && !kids.contains(&main) { kids.push(main); }
        }
    }

    pub fn press(el: &CFType) -> bool { perform(el, "AXPress") }

    /// Run a named accessibility action (`AXPress`, `AXScrollToVisible`, `AXShowMenu`, ...). True when
    /// the app accepted it, which says nothing about whether anything happened.
    pub fn perform(el: &CFType, action: &str) -> bool {
        count_call();
        let act = CFString::new(action);
        unsafe { AXUIElementPerformAction(el.as_CFTypeRef(), act.as_CFTypeRef()) == 0 }
    }

    /// A boolean attribute, if the element has one.
    pub fn bool_attr(el: &CFType, name: &str) -> Option<bool> {
        use core_foundation::boolean::CFBoolean;
        attr(el, name)?.downcast_into::<CFBoolean>().map(bool::from)
    }

    /// Notifications we ask the app to send. Registered on the application element.
    pub const NOTIFICATIONS: [&str; 6] = [
        "AXWindowCreated",
        "AXFocusedUIElementChanged",
        "AXFocusedWindowChanged",
        "AXTitleChanged",
        "AXValueChanged",
        "AXUIElementDestroyed",
    ];

    pub fn create_observer(pid: i32, cb: ObserverCallback) -> Option<CFType> {
        let mut out: Ref = std::ptr::null();
        let err = unsafe { AXObserverCreate(pid, cb, &mut out) };
        if err != 0 || out.is_null() { None } else { Some(unsafe { CFType::wrap_under_create_rule(out) }) }
    }

    pub fn add_notification(observer: &CFType, el: &CFType, name: &str, refcon: *mut c_void) -> bool {
        let n = CFString::new(name);
        unsafe { AXObserverAddNotification(observer.as_CFTypeRef(), el.as_CFTypeRef(), n.as_CFTypeRef(), refcon) == 0 }
    }

    pub fn run_loop_source(observer: &CFType) -> Ref { unsafe { AXObserverGetRunLoopSource(observer.as_CFTypeRef()) } }

    /// Whether the element says `name` may be written. A write the element does not allow can still answer
    /// success (a secure field does so for `AXSelectedText`), so this is asked before a write nothing can read back.
    pub fn settable(el: &CFType, name: &str) -> bool {
        count_call();
        let key = CFString::new(name);
        let mut ok: u8 = 0;
        // SAFETY: `el` and `key` are live CF objects; the call only writes the Boolean we pass.
        unsafe { AXUIElementIsAttributeSettable(el.as_CFTypeRef(), key.as_CFTypeRef(), &mut ok) == 0 && ok != 0 }
    }

    pub fn set_string(el: &CFType, name: &str, v: &str) -> bool {
        count_call();
        let key = CFString::new(name);
        let val = CFString::new(v);
        unsafe { AXUIElementSetAttributeValue(el.as_CFTypeRef(), key.as_CFTypeRef(), val.as_CFTypeRef()) == 0 }
    }
}

/// Parse `lsappinfo info -only name -only pid <asn>` output, e.g.
/// `"Hearth" ASN:0x0-0x3f4df4a: (in front) ... pid = 412 ...`, into `Hearth [pid 412]`, the same form the
/// faster paths give. Without a pid it falls back to `Hearth [ASN:0x0-0x3f4df4a:]`, which still tells two
/// readings apart but cannot be brought back to the front. The name is for humans and may be `?`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_front(asn: &str, info: &str) -> Option<String> {
    let asn = asn.trim();
    if !asn.starts_with("ASN:") { return None; }
    let name = info.trim_start().strip_prefix('"').and_then(|r| r.split_once('"')).map(|(n, _)| n).unwrap_or("?");
    let pid = info.split_once("pid = ").and_then(|(_, r)| r.split_whitespace().next()).and_then(|p| p.parse::<i32>().ok()).filter(|p| *p > 0);
    Some(match pid {
        Some(p) => format!("{name} [pid {p}]"),
        None => format!("{name} [{asn}]"),
    })
}

/// Full path of a process's executable.
#[cfg(target_os = "macos")]
fn exe_path(pid: i32) -> Option<String> {
    extern "C" {
        fn proc_pidpath(pid: std::ffi::c_int, buffer: *mut std::ffi::c_void, buffersize: u32) -> std::ffi::c_int;
    }
    let mut buf = vec![0u8; 4096];
    // SAFETY: proc_pidpath writes at most `buffersize` bytes into `buf`.
    let n = unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 { return None; }
    std::str::from_utf8(&buf[..n as usize]).ok().map(String::from)
}

/// Executable name of a process, from its path (what `ps -c` prints, without starting `ps`).
#[cfg(target_os = "macos")]
fn exe_name(pid: i32) -> Option<String> {
    std::path::Path::new(&exe_path(pid)?).file_name().map(|f| f.to_string_lossy().into_owned())
}

/// Names of the app bundles an executable sits inside, outermost first:
/// `/Applications/Microsoft Teams.app/Contents/MacOS/MSTeams` -> `["Microsoft Teams"]`. This is the name
/// a person gives the app, and it can differ from the process name.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn bundle_names(path: &str) -> Vec<String> {
    path.split('/').filter_map(|c| c.strip_suffix(".app")).filter(|n| !n.is_empty()).map(String::from).collect()
}

/// The Electron framework folder an executable would ship with, when it sits in an app bundle:
/// `/A/B.app/Contents/MacOS/B` -> `/A/B.app/Contents/Frameworks/Electron Framework.framework`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn electron_framework_path(exe: &str) -> Option<String> {
    let (bundle, _) = exe.split_once(".app/Contents/MacOS/")?;
    Some(format!("{bundle}.app/Contents/Frameworks/Electron Framework.framework"))
}

/// Electron and other Chromium apps keep their accessibility tree switched off until a client says it
/// is an assistive tool, so a read finds the window frame and nothing inside (Slack, VS Code). Setting
/// `AXManualAccessibility` on the application element turns the tree on for that process only; unlike
/// `AXEnhancedUserInterface` it does not change how the app animates or resizes its windows. Done once
/// per process, only for apps that ship the Electron framework. Returns true the first time it switches
/// one on, so the caller can give the app a moment to build the tree.
#[cfg(target_os = "macos")]
fn enable_web_accessibility(pid: i32, root: &core_foundation::base::CFType) -> bool {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static DONE: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    let done = DONE.get_or_init(|| Mutex::new(HashSet::new()));
    if done.lock().unwrap_or_else(|p| p.into_inner()).contains(&pid) { return false; }
    let electron = exe_path(pid).and_then(|e| electron_framework_path(&e)).is_some_and(|f| std::path::Path::new(&f).is_dir());
    // remembered either way, so a native app costs one path check for the life of the process
    done.lock().unwrap_or_else(|p| p.into_inner()).insert(pid);
    electron && ax::set_bool(root, "AXManualAccessibility", true)
}

/// The name of the innermost app bundle around an executable: what the app calls itself. A helper inside
/// `Zen.app` is `Zen Helper`; this never returns the outer `Zen`, so an allow-list entry for the outer app
/// does not reach its helpers.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn own_bundle_name(exe: &str) -> Option<String> { bundle_names(exe).pop() }

/// The frontmost app as `name [pid N]`, read in-process in about 0.2 ms. `lsappinfo` (two subprocesses,
/// about 8 ms) is the fallback if that call fails.
#[cfg(target_os = "macos")]
fn frontmost_app() -> Option<String> {
    // Launch Services in-process (0.2 ms), else the same data through `lsappinfo`
    if let Some(pid) = ax::front_pid() {
        return Some(format!("{} [pid {pid}]", exe_name(pid).unwrap_or_else(|| "?".into())));
    }
    frontmost_via_lsappinfo()
}

/// The pid in a `name [pid N]` identity, as `frontmost_app` writes it (the `lsappinfo` fallback names an
/// ASN instead, which cannot be brought forward this way).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn pid_from_identity(identity: &str) -> Option<i32> {
    identity.rsplit_once(" [pid ")?.1.strip_suffix(']')?.parse().ok().filter(|p| *p > 0)
}

/// Ask Cocoa to activate a process (`NSRunningApplication activateWithOptions:`), the way deskhand-mcp
/// does, through the Objective-C runtime directly so no extra crate is needed. Some apps ignore
/// `AXFrontmost` (it is accepted and nothing happens; seen with Chrome) and honour this one.
#[cfg(target_os = "macos")]
mod cocoa {
    use std::ffi::{c_char, c_void};

    #[link(name = "AppKit", kind = "framework")]
    extern "C" {}
    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }

    /// `NSApplicationActivateIgnoringOtherApps`: needed from a process that is not itself in front.
    const IGNORING_OTHER_APPS: usize = 1 << 1;

    /// What asking an app to quit came to.
    #[derive(Debug, PartialEq, Eq)]
    pub enum Terminate {
        /// No application is registered under that process id (a daemon, a helper): never asked.
        NotAnApp,
        /// An application with no Dock icon or menu bar (the Dock itself, a menu-bar agent): never asked.
        NotRegular,
        /// Asked; `true` when the system accepted the request (the app may still decline or take its time).
        Asked(bool),
    }

    /// Ask an ordinary application to quit, the polite way `NSRunningApplication terminate` does (the same request
    /// as cmd+q, so an app with unsaved documents asks about them). Only applications with the regular activation
    /// policy, the ones `list_apps` shows: system agents are never asked.
    pub fn terminate(pid: i32) -> Terminate {
        // SAFETY: as in `activate`: objc_msgSend with the argument and return types these selectors have.
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let r = (|| {
                let cls = objc_getClass(c"NSRunningApplication".as_ptr());
                if cls.is_null() { return Terminate::NotAnApp; }
                let find: extern "C" fn(*mut c_void, *mut c_void, i32) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
                let app = find(cls, sel_registerName(c"runningApplicationWithProcessIdentifier:".as_ptr()), pid);
                if app.is_null() { return Terminate::NotAnApp; }
                let policy: extern "C" fn(*mut c_void, *mut c_void) -> isize = std::mem::transmute(objc_msgSend as *const ());
                if policy(app, sel_registerName(c"activationPolicy".as_ptr())) != 0 { return Terminate::NotRegular; } // 0 is NSApplicationActivationPolicyRegular
                let go: extern "C" fn(*mut c_void, *mut c_void) -> bool = std::mem::transmute(objc_msgSend as *const ());
                Terminate::Asked(go(app, sel_registerName(c"terminate".as_ptr())))
            })();
            objc_autoreleasePoolPop(pool);
            r
        }
    }

    /// `NSRunningApplication activationPolicy` of the process `pid`: 0 regular (a Dock icon), 1 accessory (a menu-bar app),
    /// 2 prohibited (a background helper); `None` for a process that is not an application. Read only.
    pub fn activation_policy(pid: i32) -> Option<isize> {
        // SAFETY: as in `activate`: objc_msgSend with the types these selectors have; nothing is kept past the pool.
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let r = (|| {
                let cls = objc_getClass(c"NSRunningApplication".as_ptr());
                if cls.is_null() { return None; }
                let find: extern "C" fn(*mut c_void, *mut c_void, i32) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
                let app = find(cls, sel_registerName(c"runningApplicationWithProcessIdentifier:".as_ptr()), pid);
                if app.is_null() { return None; }
                let policy: extern "C" fn(*mut c_void, *mut c_void) -> isize = std::mem::transmute(objc_msgSend as *const ());
                Some(policy(app, sel_registerName(c"activationPolicy".as_ptr())))
            })();
            objc_autoreleasePoolPop(pool);
            r
        }
    }

    /// The bundle identifier of the application running as `pid` (`com.apple.finder`), or `None` for a process that is
    /// not an application or has none. Read only.
    pub fn bundle_id(pid: i32) -> Option<String> {
        // SAFETY: as in `activate`: objc_msgSend with the types these selectors have; the string is copied before the pool drains.
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let r = (|| {
                let cls = objc_getClass(c"NSRunningApplication".as_ptr());
                if cls.is_null() { return None; }
                let find: extern "C" fn(*mut c_void, *mut c_void, i32) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
                let app = find(cls, sel_registerName(c"runningApplicationWithProcessIdentifier:".as_ptr()), pid);
                if app.is_null() { return None; }
                let get: extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
                let ns = get(app, sel_registerName(c"bundleIdentifier".as_ptr()));
                if ns.is_null() { return None; }
                let utf8: extern "C" fn(*mut c_void, *mut c_void) -> *const c_char = std::mem::transmute(objc_msgSend as *const ());
                let p = utf8(ns, sel_registerName(c"UTF8String".as_ptr()));
                if p.is_null() { return None; }
                std::ffi::CStr::from_ptr(p).to_str().ok().map(String::from)
            })();
            objc_autoreleasePoolPop(pool);
            r
        }
    }

    /// True if the app was found and the request was accepted (not that it took effect).
    pub fn activate(pid: i32) -> bool {
        // SAFETY: standard objc_msgSend calls with the argument types the selectors take; the pool
        // frees the autoreleased NSRunningApplication on this thread.
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let found = (|| {
                let cls = objc_getClass(c"NSRunningApplication".as_ptr());
                if cls.is_null() { return false; }
                let find: extern "C" fn(*mut c_void, *mut c_void, i32) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
                let app = find(cls, sel_registerName(c"runningApplicationWithProcessIdentifier:".as_ptr()), pid);
                if app.is_null() { return false; }
                let go: extern "C" fn(*mut c_void, *mut c_void, usize) -> bool = std::mem::transmute(objc_msgSend as *const ());
                go(app, sel_registerName(c"activateWithOptions:".as_ptr()), IGNORING_OTHER_APPS)
            })();
            objc_autoreleasePoolPop(pool);
            found
        }
    }
}

/// Wait up to `ms` for `pid` to be the frontmost app.
#[cfg(target_os = "macos")]
fn wait_for_front(pid: i32, ms: u64) -> bool {
    let t = std::time::Instant::now();
    loop {
        if ax::front_pid() == Some(pid) { return true; }
        if t.elapsed().as_millis() as u64 >= ms { return false; }
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
}

/// Bring the app named by a frontmost identity back to the front, and say whether it actually is. First the
/// accessibility `AXFrontmost` attribute (about 12 ms when it works), then Cocoa's activate for the apps
/// that accept the first and ignore it. Each is judged by looking at who is in front afterwards, not by
/// what the call returned.
#[cfg(target_os = "macos")]
fn bring_to_front(identity: &str) -> bool {
    let Some(pid) = pid_from_identity(identity) else { return false };
    if ax::app_root(pid).is_some_and(|app| ax::set_bool(&app, "AXFrontmost", true)) && wait_for_front(pid, 60) {
        return true;
    }
    cocoa::activate(pid) && wait_for_front(pid, 400)
}

/// The thread that watches the front app while an action's window is open, and acts on the `FocusWatch`'s
/// commands. It sleeps until an action begins and goes back to sleep when the window closes, so an idle
/// daemon spends nothing on it.
#[cfg(target_os = "macos")]
mod focus_monitor {
    use super::{bring_to_front, frontmost_app, ax};
    use deskhand_core::{FocusCommand, FocusWatch};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
    use std::time::{Duration, Instant};

    /// How often the front app is read while a window is open. Each read is a sub-millisecond in-process call.
    const SAMPLE: Duration = Duration::from_millis(15);

    pub struct Monitor {
        pub watch: Mutex<FocusWatch>,
        cv: Condvar,
    }

    static MONITOR: OnceLock<Arc<Monitor>> = OnceLock::new();

    pub fn get() -> &'static Arc<Monitor> {
        MONITOR.get_or_init(|| {
            let m = Arc::new(Monitor { watch: Mutex::new(FocusWatch::new(false)), cv: Condvar::new() });
            let t = Arc::clone(&m);
            let _ = std::thread::Builder::new().name("deskhand-focus".into()).spawn(move || run(t));
            m
        })
    }

    pub fn existing() -> Option<&'static Arc<Monitor>> { MONITOR.get() }

    impl Monitor {
        pub fn lock(&self) -> MutexGuard<'_, FocusWatch> { self.watch.lock().unwrap_or_else(|p| p.into_inner()) }
        pub fn wake(&self) { self.cv.notify_all(); }
    }

    fn run(m: Arc<Monitor>) {
        loop {
            {
                let mut g = m.lock();
                while !g.is_active(Instant::now()) {
                    g = m.cv.wait(g).unwrap_or_else(|p| p.into_inner());
                }
            }
            std::thread::sleep(SAMPLE);
            let front = frontmost_app();
            let idle = ax::user_idle_secs().map(Duration::from_secs_f64);
            let cmd = m.lock().sample(Instant::now(), front.as_deref(), idle);
            if let Some(FocusCommand::Restore(who)) = cmd {
                let ok = bring_to_front(&who);
                m.lock().restore_result(ok);
            }
        }
    }
}

/// The thread that watches for the person pressing Escape twice. It starts the first time the engine asks
/// whether a stop happened (so a process that only ever reads never runs it), polls the key's state every
/// 20 ms, and feeds the samples to the `StopDetector`, which decides. A stop is latched until taken.
#[cfg(target_os = "macos")]
mod stop_monitor {
    use super::ax;
    use deskhand_core::StopDetector;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    const SAMPLE: Duration = Duration::from_millis(20);
    static PENDING: AtomicBool = AtomicBool::new(false);
    static STARTED: OnceLock<()> = OnceLock::new();

    /// Whether a stop is waiting, without clearing it (the engine's own look, at the next action, still finds it).
    pub fn pending() -> bool {
        STARTED.get_or_init(|| { let _ = std::thread::Builder::new().name("deskhand-stop".into()).spawn(run); });
        PENDING.load(Ordering::SeqCst)
    }

    /// Whether a stop happened since the last call (clears it), starting the watcher if it is not running.
    pub fn take() -> bool {
        STARTED.get_or_init(|| { let _ = std::thread::Builder::new().name("deskhand-stop".into()).spawn(run); });
        PENDING.swap(false, Ordering::SeqCst)
    }

    fn run() {
        let mut detector = StopDetector::new();
        loop {
            std::thread::sleep(SAMPLE);
            if detector.sample(Instant::now(), ax::escape_down()) {
                PENDING.store(true, Ordering::SeqCst);
            }
        }
    }
}

/// Whether the account running deskhand is the one logged in at the console. Accessibility and app lookup
/// are per login session: a process of another account reads nothing, with a permission error that does not say why.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn console_user_check(mine: Option<u32>, console: Option<u32>) -> Check {
    match (mine, console) {
        (Some(m), Some(c)) if m != c => Check::new("user", false,
            format!("running as uid {m}, but the desktop belongs to uid {c}: Accessibility and app lookup are per user, so apps on that desktop cannot be read from here; run deskhand as the logged-in user")),
        (Some(m), Some(_)) => Check::new("user", true, format!("running as uid {m}, the logged-in desktop user")),
        _ => Check::new("user", true, "could not tell which account owns the desktop (no console, or the lookup failed)"),
    }
}

#[cfg(target_os = "macos")]
fn process_uid(pid: i32) -> Option<u32> {
    let o = std::process::Command::new("/bin/ps").args(["-o", "uid=", "-p", &pid.to_string()]).output().ok()?;
    if !o.status.success() { return None; }
    String::from_utf8_lossy(&o.stdout).trim().parse().ok()
}

#[cfg(target_os = "macos")]
fn current_uid() -> Option<u32> {
    let o = std::process::Command::new("/usr/bin/id").arg("-u").output().ok()?;
    String::from_utf8_lossy(&o.stdout).trim().parse().ok()
}

#[cfg(target_os = "macos")]
fn console_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/dev/console").ok().map(|m| m.uid())
}

#[cfg(target_os = "macos")]
fn frontmost_via_lsappinfo() -> Option<String> {
    let run = |args: &[&str]| {
        let o = std::process::Command::new("lsappinfo").args(args).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let asn = run(&["front"])?;
    let info = run(&["info", "-only", "name", "-only", "pid", asn.trim()]).unwrap_or_default();
    parse_front(&asn, &info)
}

/// Foreground app names from `lsappinfo list`: entries look like
/// ` 3) "Finder" ASN:0x0-0x1001:` and carry `type="Foreground"` on a later line of the same entry.
/// Background-only agents and UI-element helpers are not apps an agent can usefully read.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_foreground_apps(list: &str) -> Vec<String> {
    parse_foreground_entries(list).into_iter().map(|e| e.name).collect()
}

/// One foreground app as `lsappinfo list` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct LsEntry { name: String, bundle_id: Option<String>, bundle_path: Option<String>, exe_path: Option<String>, pid: Option<i32> }

/// The foreground apps of `lsappinfo list` with the bundle identifier and pid each entry gives (`bundleID="com.apple.mail"`;
/// `bundleID=[ NULL ]` is none; `pid = 412`), in the order listed. An entry whose name has a control character is
/// not an app name and is left out: a name an app chose can carry a line break and with it the lines of a whole
/// entry that is not there (see `app_infos_from`, which checks each entry against the process table).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_foreground_entries(list: &str) -> Vec<LsEntry> {
    let mut out = vec![];
    let mut current: Option<LsEntry> = None;
    for line in list.lines() {
        let t = line.trim_start();
        let head = t.split_once(") \"").filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if let Some((_, rest)) = head {
            current = rest.split_once("\" ASN:").map(|(name, _)| LsEntry { name: name.to_string(), bundle_id: None, bundle_path: None, exe_path: None, pid: None });
        } else if let (Some(e), Some(v)) = (current.as_mut(), t.strip_prefix("bundleID=\"")) {
            e.bundle_id = v.split_once('"').map(|(id, _)| id.to_string()).filter(|id| !id.is_empty());
        } else if let (Some(e), Some(v)) = (current.as_mut(), t.strip_prefix("bundle path=\"")) {
            e.bundle_path = v.rsplit_once('"').map(|(p, _)| p.to_string()).filter(|p| !p.is_empty());
        } else if let (Some(e), Some(v)) = (current.as_mut(), t.strip_prefix("executable path=\"")) {
            e.exe_path = v.rsplit_once('"').map(|(p, _)| p.to_string()).filter(|p| !p.is_empty());
        } else if t.contains("type=\"Foreground\"") {
            if let Some(mut e) = current.take() {
                e.pid = t.strip_prefix("pid = ").and_then(|r| r.split_whitespace().next()).and_then(|p| p.parse::<i32>().ok()).filter(|p| *p > 0);
                if !e.name.chars().any(char::is_control) { out.push(e); }
            }
        }
    }
    out
}

/// Ordinary windows of a process among the window server's: layer 0 and not a sliver (the same test `pick_window`
/// uses to choose a window to photograph).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn count_windows(all: &[(i32, Win)], pid: i32) -> u32 {
    all.iter().filter(|(p, w)| *p == pid && w.layer == 0 && w.w >= 50.0 && w.h >= 50.0).count() as u32
}

/// `list_apps` with what is known: the apps `list_apps` lists, each with its bundle identifier (from the same
/// `lsappinfo` entry), its own pid, how many ordinary windows it has on screen, and whether it is the app in front
/// (`front` is the pid in front, `None` when that could not be read: then nothing is said, not "no"). Every entry
/// is a process, so an app running several times is several entries, numbered `instance` from 1 in pid order; the
/// sole instance of an app has no number. `pids_of_name` gives every process whose name is that name: an entry is
/// believed only if its pid is one of them. `windows` is `None` when the window server gave no list: then the count
/// is left out, not reported as zero.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn app_infos_from(lsappinfo_list: &str, pids_of_name: impl Fn(&str) -> Vec<i32>, exe_of_pid: impl Fn(i32) -> Option<String>, windows: Option<&[(i32, Win)]>, front: Option<i32>) -> Vec<deskhand_core::AppInfo> {
    let mut out: Vec<(deskhand_core::AppInfo, i32)> = vec![];
    for e in parse_foreground_entries(lsappinfo_list) {
        // the pid is the entry's own, and the entry must agree with the process table about whose it is: an entry that
        // a hostile name forged (another app's name, another pid) does not, and is not listed
        let Some(pid) = e.pid.filter(|p| pids_of_name(&e.name).contains(p)) else { continue };
        // and so must the paths the entry gives: the executable is the one this pid runs and the bundle is around it, else
        // the entry is somebody's story about this pid and none of it is believed
        let Some(real) = exe_of_pid(pid) else { continue };
        if e.exe_path.as_deref().is_some_and(|p| p != real) { continue; }
        if e.bundle_path.as_deref().is_some_and(|b| !real.starts_with(&format!("{}/", b.trim_end_matches('/')))) { continue; }
        let mut i = deskhand_core::AppInfo::named(e.name).with_pid(pid as u32);
        // an identifier is shown only when the entry's bundle was checked above: nothing else vouches for it
        if let (Some(b), Some(_)) = (e.bundle_id, &e.bundle_path) { i = i.with_bundle_id(b); }
        if let Some(w) = windows { i = i.with_windows(count_windows(w, pid)); }
        if let Some(f) = front { i = i.with_frontmost(f == pid); }
        out.push((i, pid));
    }
    out.sort_by(|a, b| a.0.name.cmp(&b.0.name).then(a.1.cmp(&b.1)));
    out.dedup_by(|a, b| a.0.name == b.0.name && a.1 == b.1);
    // the number of each instance, for the names that appear more than once
    let mut infos: Vec<deskhand_core::AppInfo> = Vec::with_capacity(out.len());
    let mut n = 0u32;
    for k in 0..out.len() {
        let same_as_prev = k > 0 && out[k - 1].0.name == out[k].0.name;
        let same_as_next = out.get(k + 1).is_some_and(|x| x.0.name == out[k].0.name);
        n = if same_as_prev { n + 1 } else { 1 };
        let mut i = out[k].0.clone();
        if same_as_prev || same_as_next { i = i.with_instance(n); }
        infos.push(i);
    }
    infos
}

/// Names that are both foreground apps and exactly resolvable by `tree` (the process name can differ
/// from the display name, e.g. for some Electron apps; those are left out rather than listed wrongly).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn list_apps(lsappinfo_list: &str, resolves: impl Fn(&str) -> bool) -> Vec<String> {
    let mut names: Vec<String> = parse_foreground_apps(lsappinfo_list).into_iter().filter(|n| resolves(n)).collect();
    names.sort();
    names.dedup();
    names
}

/// What an app name stands for among the processes: nothing, one process, or several that it cannot choose between.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum Found { No, One(i32), Many(Vec<i32>) }

/// Of the processes that go by one name (`cands`, in pid order), the one the name means. An app that runs more than once
/// is `Many`: the pids are given and none is chosen. A name that other, non-app processes share (an app and the
/// background process it started under its own name) means the app; a name only helpers go by means the lowest pid, as it always did.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn narrow(cands: Vec<i32>, is_app: impl Fn(i32) -> bool) -> Found {
    match cands.len() {
        0 => Found::No,
        1 => Found::One(cands[0]),
        _ => {
            let apps: Vec<i32> = cands.iter().copied().filter(|&p| is_app(p)).collect();
            match apps.len() {
                0 => Found::One(cands[0]),
                1 => Found::One(apps[0]),
                _ => Found::Many(apps),
            }
        }
    }
}

/// Resolve an `app` argument among `pids` (every pid, ascending). `Name#pid` is the process `pid` if it runs an app called
/// `Name` (`names_it`), and nothing otherwise: a pid is a selector, never a way to reach another app, and a reused pid
/// reaches nothing. A bare name is `narrow`ed. Names are compared as plain strings, never as a pattern or an option.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn pick(app: &str, pids: &[i32], names_it: impl Fn(i32, &str) -> bool, is_app: impl Fn(i32) -> bool) -> Found {
    match deskhand_core::split_instance(app) {
        (name, Some(pid)) => match i32::try_from(pid) {
            Ok(p) if pids.contains(&p) && names_it(p, name) => Found::One(p),
            _ => Found::No,
        },
        (name, None) => narrow(pids.iter().copied().filter(|&p| names_it(p, name)).collect(), is_app),
    }
}

/// Every process id, ascending (`ps` lists by pid: the same order as before when two processes share a name).
#[cfg(target_os = "macos")]
fn all_pids() -> Vec<i32> {
    use std::ffi::c_int;
    extern "C" {
        fn proc_listallpids(buffer: *mut std::ffi::c_void, buffersize: c_int) -> c_int;
    }
    // SAFETY: the call writes only inside the buffer, whose size in bytes we pass.
    let mut pids: Vec<c_int> = unsafe {
        let n = proc_listallpids(std::ptr::null_mut(), 0);
        if n <= 0 { return vec![]; }
        let mut v = vec![0 as c_int; n as usize + 64];
        let got = proc_listallpids(v.as_mut_ptr().cast(), (v.len() * std::mem::size_of::<c_int>()) as c_int);
        if got <= 0 { return vec![]; }
        v.truncate(got as usize);
        v
    };
    pids.sort_unstable();
    pids.retain(|&p| p > 0);
    pids
}

/// Whether the process is an application the system knows (a Dock icon or a menu-bar app), not a background helper.
#[cfg(target_os = "macos")]
fn is_gui_app(pid: i32) -> bool { cocoa::activation_policy(pid).is_some_and(|p| p == 0 || p == 1) }

/// The app whose process name is exactly `app` (or `Name#pid`). Done in-process: a `ps` subprocess here cost about
/// 24 ms on every read and every action.
#[cfg(target_os = "macos")]
fn find_exact(app: &str) -> Found { pick(app, &all_pids(), |p, n| exe_name(p).as_deref() == Some(n), is_gui_app) }

/// The app called `app` by its bundle (`Visual Studio Code` runs as `Code`): the main process of the bundle with that name.
#[cfg(target_os = "macos")]
fn find_bundle(app: &str) -> Found { pick(app, &all_pids(), |p, n| exe_path(p).is_some_and(|e| is_main_process_of(&e, n)), is_gui_app) }

/// The running app an `app` argument means: by process name, else by bundle name.
#[cfg(target_os = "macos")]
fn find_running(app: &str) -> Found {
    match find_exact(app) { Found::No => find_bundle(app), f => f }
}

/// What a call that reads or acts on `app` may use: the one process, or nothing, with the reason left for
/// `unavailable_detail` when the name fits several (the error then lists their pids and says how to pick one).
#[cfg(target_os = "macos")]
fn one_pid(app: &str, f: Found) -> Option<i32> {
    match f {
        Found::One(p) => Some(p),
        Found::Many(pids) => {
            let pids: Vec<u32> = pids.into_iter().map(|p| p as u32).collect();
            note_unavailable(app, deskhand_core::ambiguous_detail(app, &pids));
            None
        }
        Found::No => None,
    }
}

/// The pid of the app whose process name is exactly `app`. `None` when there is none, or when the name fits
/// several running instances (then the reason is noted; see `one_pid`). Never the lowest of several apps.
#[cfg(target_os = "macos")]
fn pid_of(app: &str) -> Option<i32> { one_pid(app, find_exact(app)) }

/// Whether a window of `app` whose title holds `title_has` is on the Space in front: `Some(false)` only when it is on another
/// Space, `None` when that cannot be told (see `space_verdict`). Accessibility lists an app's windows on the Space in front;
/// behind a full-screen app it lists at most the window the app brought forward last.
#[cfg(target_os = "macos")]
pub fn window_on_this_space(app: &str, title_has: &str) -> Option<bool> {
    let pid = pid_of(app)?;
    let has = |w: &Win| w.layer == 0 && w.title.contains(title_has);
    let known = cgwin::windows_of_any(pid).iter().any(has);
    let on_screen = cgwin::windows_of(pid).iter().any(has);
    let root = ax::app_root(pid);
    let hidden = root.as_ref().map(|r| ax::bool_attr(r, "AXHidden").unwrap_or(false));
    // the window as accessibility lists it, if it does: a minimized window is listed, with AXMinimized
    let minimized = root.as_ref().and_then(|r| {
        ax::children(r).into_iter()
            .filter(|w| ax::string_attr(w, "AXRole").as_deref() == Some("AXWindow"))
            .find(|w| ax::string_attr(w, "AXTitle").is_some_and(|t| t.contains(title_has)))
            .map(|w| ax::bool_attr(&w, "AXMinimized").unwrap_or(false))
    });
    space_verdict(known, on_screen, hidden, minimized)
}

/// The answer of `window_on_this_space` from what was read. The window server says a window is not on screen when it is on
/// another Space, but also when it is minimized or its app is hidden: those (and anything unread) answer `None`, never "another
/// Space", so a check that would skip for the Space fails instead. `hidden`: the app's AXHidden (`None`: not read).
/// `minimized`: AXMinimized of the window as accessibility lists it (`None`: not listed, which is what another Space looks like).
pub fn space_verdict(known: bool, on_screen: bool, hidden: Option<bool>, minimized: Option<bool>) -> Option<bool> {
    if !known { return None; }
    if on_screen { return Some(true); }
    match (hidden, minimized) {
        // not on screen, the app not hidden, and accessibility does not list the window (so not as minimized either)
        (Some(false), None) => Some(false),
        _ => None,
    }
}

/// Every process the policy must think of for `app`: the one it means, or all that it could mean (a name that fits several
/// instances is judged as the app they all are, not as nothing).
#[cfg(target_os = "macos")]
fn policy_pids(app: &str) -> Vec<i32> {
    match find_running(app) { Found::One(p) => vec![p], Found::Many(v) => v, Found::No => vec![] }
}

#[cfg(target_os = "macos")]
fn resolve(app: &str, path: &[usize]) -> Result<core_foundation::base::CFType, ErrorCode> {
    if !ax::trusted() { return Err(ErrorCode::PermissionDenied); }
    let mut el = ax::app_root(pid_of(app).ok_or(ErrorCode::NotFound)?).ok_or(ErrorCode::NotFound)?;
    for &i in path {
        el = ax::children(&el).into_iter().nth(i).ok_or(ErrorCode::NotFound)?;
    }
    Ok(el)
}

/// Path id ("0.2.1") of `el` under its application root, found by walking AXParent
/// and locating each element among its parent's children. `None` if it cannot be placed
/// (destroyed elements, or deeper than the tree walk goes).
#[cfg(target_os = "macos")]
fn element_path(el: &core_foundation::base::CFType) -> Option<String> {
    element_path_with(el, &mut |parent, _fresh| ax::children(parent))
}

/// `element_path` with the way a parent's children are listed left to the caller, so an event burst can answer from a
/// short-lived cache (R5.5, F24). The walk itself is `deskhand_core::enumcache::locate`, which asks a fresh list before
/// it gives up on an element a cached one did not hold.
#[cfg(target_os = "macos")]
fn element_path_with(el: &core_foundation::base::CFType, children: &mut dyn FnMut(&core_foundation::base::CFType, bool) -> Vec<core_foundation::base::CFType>) -> Option<String> {
    let idx = deskhand_core::enumcache::locate(
        el,
        |cur| ax::attr(cur, "AXParent"),
        |parent| ax::string_attr(parent, "AXRole").as_deref() == Some("AXApplication"),
        children,
        MAX_DEPTH,
    )?;
    Some(idx.iter().fold(String::new(), |p, &i| child_id(&p, i)))
}

/// How long a listing of an element's children serves the events of one burst. A person typing raises one event per key;
/// anything that can change the tree's shape (a window made or closed, an element destroyed, focus moved) empties the cache first.
#[cfg(target_os = "macos")]
const EVENT_CACHE_TTL: std::time::Duration = std::time::Duration::from_millis(150);

/// The counters every observer's cache counts into (`Platform::cache_stats`).
#[cfg(target_os = "macos")]
fn event_cache_counters() -> &'static std::sync::Arc<deskhand_core::CacheCounters> {
    static COUNTERS: std::sync::OnceLock<std::sync::Arc<deskhand_core::CacheCounters>> = std::sync::OnceLock::new();
    COUNTERS.get_or_init(deskhand_core::CacheCounters::new)
}

/// AX calls made during `tree_view` (`Platform::platform_calls`, R0.5).
#[cfg(target_os = "macos")]
fn ax_call_counter() -> &'static std::sync::Arc<deskhand_core::CallCounter> {
    static COUNTER: std::sync::OnceLock<std::sync::Arc<deskhand_core::CallCounter>> = std::sync::OnceLock::new();
    COUNTER.get_or_init(deskhand_core::CallCounter::new)
}

#[cfg(target_os = "macos")]
struct ObserverCtx {
    app: String,
    sink: EventSink,
    /// What listing each element's children answered a moment ago (see `EVENT_CACHE_TTL`). Only the observer's own
    /// thread calls the callback, so the lock is never contended; it is here because the context is shared by reference.
    children: std::sync::Mutex<deskhand_core::enumcache::EnumCache<core_foundation::base::CFType, Vec<core_foundation::base::CFType>>>,
}

#[cfg(target_os = "macos")]
fn kind_of(notification: &str) -> Option<EventKind> {
    Some(match notification {
        "AXWindowCreated" => EventKind::WindowCreated,
        "AXFocusedUIElementChanged" | "AXFocusedWindowChanged" => EventKind::FocusChanged,
        "AXTitleChanged" => EventKind::TitleChanged,
        "AXValueChanged" => EventKind::ValueChanged,
        "AXUIElementDestroyed" => EventKind::ElementDestroyed,
        _ => return None,
    })
}

#[cfg(target_os = "macos")]
extern "C" fn on_notification(
    _observer: *const std::ffi::c_void,
    element: *const std::ffi::c_void,
    notification: *const std::ffi::c_void,
    refcon: *mut std::ffi::c_void,
) {
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::string::{CFString, CFStringRef};
    // A panic must not unwind across the C boundary.
    let _ = std::panic::catch_unwind(|| {
        if element.is_null() || notification.is_null() || refcon.is_null() { return; }
        // SAFETY: refcon is the Box<ObserverCtx> leaked by `subscribe`, which stops and joins
        // this run loop before freeing it. The element and notification are valid for the call.
        let ctx = unsafe { &*(refcon as *const ObserverCtx) };
        let name = unsafe { CFString::wrap_under_get_rule(notification as CFStringRef) }.to_string();
        let Some(kind) = kind_of(&name) else { return };
        let el = unsafe { CFType::wrap_under_get_rule(element) };
        let mut ev = Event::new(&ctx.app, kind);
        if kind == EventKind::ElementDestroyed { ctx.children.lock().unwrap_or_else(|p| p.into_inner()).clear(); }
        if kind != EventKind::ElementDestroyed {
            ev.id = {
                let mut cache = ctx.children.lock().unwrap_or_else(|p| p.into_inner());
                // the shape of the tree may have changed (or the windows been reordered): start from fresh listings
                if matches!(kind, EventKind::WindowCreated | EventKind::FocusChanged) { cache.clear(); }
                let now = std::time::Instant::now();
                element_path_with(&el, &mut |parent, fresh| {
                    if fresh { cache.refresh(parent, now, || ax::children(parent)) } else { cache.get_or_fetch(parent, now, || ax::children(parent)) }
                })
            };
            let f = ax::facts(&el);
            ev.title = Some(pick_label(f.title, f.description)).filter(|t| !t.is_empty());
            if kind == EventKind::ValueChanged {
                // the same rule as the tree: a password's value is never reported
                ev.value = value_text(&f.role, f.subrole.as_deref(), f.value).map(|v| snippet(&v, 80));
            }
            // a secure field says `AXTextField` with an `AXSecureTextField` subrole: the role alone does not tell (R7.9)
            ev.secure = is_secure(&f.role, f.subrole.as_deref());
            ev.role = Some(f.role);
        }
        (ctx.sink)(ev);
    });
}

/// `CFRunLoop` is not `Send`, but `CFRunLoopStop` is documented as thread-safe,
/// and stopping is all we do with it from another thread.
#[cfg(target_os = "macos")]
struct StopHandle(core_foundation::runloop::CFRunLoop);
#[cfg(target_os = "macos")]
unsafe impl Send for StopHandle {}

/// Body of the observer thread: register, report back, then run until stopped.
#[cfg(target_os = "macos")]
fn observer_thread(pid: i32, ctx: usize, ready: std::sync::mpsc::Sender<Result<StopHandle, ErrorCode>>) {
    use core_foundation::base::TCFType;
    use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop, CFRunLoopSource, CFRunLoopSourceRef};
    let setup = || -> Result<_, ErrorCode> {
        let observer = ax::create_observer(pid, on_notification).ok_or(ErrorCode::Unsupported)?;
        let app = ax::app_root(pid).ok_or(ErrorCode::NotFound)?;
        let added = ax::NOTIFICATIONS.iter()
            .filter(|n| ax::add_notification(&observer, &app, n, ctx as *mut std::ffi::c_void))
            .count();
        if added == 0 { return Err(ErrorCode::Unsupported); }
        let src = ax::run_loop_source(&observer);
        if src.is_null() { return Err(ErrorCode::Unsupported); }
        let source = unsafe { CFRunLoopSource::wrap_under_get_rule(src as CFRunLoopSourceRef) };
        let rl = CFRunLoop::get_current();
        rl.add_source(&source, unsafe { kCFRunLoopDefaultMode });
        Ok((observer, source, rl))
    };
    match setup() {
        Ok((_observer, _source, rl)) => {
            let _ = ready.send(Ok(StopHandle(rl)));
            CFRunLoop::run_current(); // returns when `Subscription` drops and calls stop()
        }
        Err(e) => { let _ = ready.send(Err(e)); }
    }
}

/// Where `len` characters from character offset `start` sit in `text`, in the UTF-16 units the
/// accessibility API counts in, and the characters they cover. `None` if the range runs past the end.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn utf16_range(text: &str, start: usize, len: usize) -> Option<(isize, isize, String)> {
    let total = text.chars().count();
    if start.checked_add(len)? > total { return None; }
    let before: usize = text.chars().take(start).map(char::len_utf16).sum();
    let picked: String = text.chars().skip(start).take(len).collect();
    Some((before as isize, picked.encode_utf16().count() as isize, picked))
}

/// Whether an executable path is the main process of the app bundle called `name`: the innermost
/// `.app` folder around it is `name.app` and it sits in `Contents/MacOS` (so `Foo.app/.../Foo Helper.app`
/// helpers are not it).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_main_process_of(exe: &str, name: &str) -> bool {
    let Some((bundle, rest)) = exe.rsplit_once(".app/Contents/MacOS/") else { return false };
    !rest.contains('/') && bundle.rsplit('/').next() == Some(name)
}

/// A window of an app as the window server lists it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct Win { id: u32, layer: i32, x: f64, y: f64, w: f64, h: f64, title: String }

/// The window to photograph for an app: an ordinary window (layer 0, not a sliver) with the most area.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn pick_window(wins: &[Win]) -> Option<&Win> {
    // the list is front to back: of several windows with the same area the frontmost wins (`max_by` alone would
    // return the last, i.e. the backmost, and a photograph of the wrong window of a document app)
    let mut best: Option<&Win> = None;
    for w in wins.iter().filter(|w| w.layer == 0 && w.w >= 50.0 && w.h >= 50.0) {
        if best.is_none_or(|b| w.w * w.h > b.w * b.h) { best = Some(w); }
    }
    best
}

/// A new folder under the temp directory that only this user can enter (mode 0700), with a name no one else made: it is
/// created, never reused, and creation fails if the name is already taken (a planted folder or link).
#[cfg(target_os = "macos")]
fn private_temp_dir(prefix: &str) -> std::io::Result<std::path::PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    Ok(dir)
}

/// Whether a window is where and the size it was, to within a point: a picture taken meanwhile is of that window.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn geometry_unchanged(before: &Win, after: &Win) -> bool {
    [(before.x, after.x), (before.y, after.y), (before.w, after.w), (before.h, after.h)].iter().all(|(a, b)| (a - b).abs() <= 1.0)
}

/// The arguments that make `sips` cut a picture in place to `c`: `-c HEIGHT WIDTH --cropOffset Y X`, the offset
/// being the cut's top-left corner from the picture's top-left corner.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn sips_crop_args(c: &deskhand_core::zoom::Crop) -> Vec<String> {
    ["-c".to_string(), c.ph.to_string(), c.pw.to_string(), "--cropOffset".to_string(), c.py.to_string(), c.px.to_string()].into()
}

/// Width and height of a PNG, from its header, so a picture never has to be decoded.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn png_size(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 24 || &b[..8] != b"\x89PNG\r\n\x1a\n" || &b[12..16] != b"IHDR" { return None; }
    Some((u32::from_be_bytes(b[16..20].try_into().ok()?), u32::from_be_bytes(b[20..24].try_into().ok()?)))
}

#[cfg(target_os = "macos")]
mod cgwin {
    use super::Win;
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" { fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *const c_void; }

    fn num(d: &CFDictionary<CFString, CFType>, key: &str) -> Option<f64> {
        d.find(CFString::new(key))?.downcast::<CFNumber>()?.to_f64()
    }

    /// Every on-screen window, front to back (the window server lists them in that order), for deciding what
    /// is on top at a point.
    pub fn stack() -> Vec<super::StackWin> {
        const ON_SCREEN_ONLY: u32 = 1;
        const EXCLUDE_DESKTOP: u32 = 1 << 4;
        // SAFETY: the call returns an owned CFArray of CFDictionary, or null.
        let raw = unsafe { CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP, 0) };
        if raw.is_null() { return vec![]; }
        let arr = unsafe { core_foundation::array::CFArray::<*const c_void>::wrap_under_create_rule(raw as _) };
        let mut out = vec![];
        for item in arr.iter() {
            // SAFETY: each element of the array is a CFDictionary that the array keeps alive.
            let d = unsafe { CFDictionary::<CFString, CFType>::wrap_under_get_rule(*item as CFDictionaryRef) };
            let (Some(pid), Some(bounds)) = (num(&d, "kCGWindowOwnerPID"), d.find(CFString::new("kCGWindowBounds"))) else { continue };
            // SAFETY: kCGWindowBounds is a CFDictionary of numbers.
            let b = unsafe { CFDictionary::<CFString, CFType>::wrap_under_get_rule(bounds.as_CFTypeRef() as CFDictionaryRef) };
            let layer = num(&d, "kCGWindowLayer").unwrap_or(0.0) as i32;
            let rect = super::Rect { x: num(&b, "X").unwrap_or(0.0), y: num(&b, "Y").unwrap_or(0.0), w: num(&b, "Width").unwrap_or(0.0), h: num(&b, "Height").unwrap_or(0.0) };
            // the activity pill takes no clicks, so it is never what one lands on (see `indicator::is_pill`)
            if crate::indicator::is_pill(pid as i32, layer, rect.w, rect.h) { continue; }
            out.push(super::StackWin { pid: pid as i32, layer, alpha: num(&d, "kCGWindowAlpha").unwrap_or(1.0), rect });
        }
        out
    }

    /// Every on-screen window with the pid that owns it, front to back; `None` when the window server gave no list
    /// (so a caller can tell "no windows" from "could not look").
    pub fn all_windows() -> Option<Vec<(i32, Win)>> { windows(true) }

    /// The windows the window server lists, on screen or not (`on_screen_only` false adds those of a hidden app, on another
    /// Space or minimized), with the pid that owns each.
    fn windows(on_screen_only: bool) -> Option<Vec<(i32, Win)>> {
        const ON_SCREEN_ONLY: u32 = 1;
        const EXCLUDE_DESKTOP: u32 = 1 << 4;
        // SAFETY: the call returns an owned CFArray of CFDictionary, or null.
        let raw = unsafe { CGWindowListCopyWindowInfo(if on_screen_only { ON_SCREEN_ONLY } else { 0 } | EXCLUDE_DESKTOP, 0) };
        if raw.is_null() { return None; }
        let arr = unsafe { core_foundation::array::CFArray::<*const c_void>::wrap_under_create_rule(raw as _) };
        let mut out = vec![];
        for item in arr.iter() {
            // SAFETY: each element of the array is a CFDictionary that the array keeps alive.
            let d = unsafe { CFDictionary::<CFString, CFType>::wrap_under_get_rule(*item as CFDictionaryRef) };
            let Some(pid) = num(&d, "kCGWindowOwnerPID") else { continue };
            let Some(bounds) = d.find(CFString::new("kCGWindowBounds")) else { continue };
            // SAFETY: kCGWindowBounds is a CFDictionary of numbers.
            let b = unsafe { CFDictionary::<CFString, CFType>::wrap_under_get_rule(bounds.as_CFTypeRef() as CFDictionaryRef) };
            let title = d.find(CFString::new("kCGWindowName")).and_then(|v| v.downcast::<CFString>()).map(|s| s.to_string()).unwrap_or_default();
            out.push((pid as i32, Win {
                id: num(&d, "kCGWindowNumber").unwrap_or(0.0) as u32,
                layer: num(&d, "kCGWindowLayer").unwrap_or(0.0) as i32,
                x: num(&b, "X").unwrap_or(0.0), y: num(&b, "Y").unwrap_or(0.0),
                w: num(&b, "Width").unwrap_or(0.0), h: num(&b, "Height").unwrap_or(0.0),
                title,
            }));
        }
        Some(out)
    }

    /// On-screen windows owned by `pid` (a window on another Space, or minimized, is not listed).
    pub fn windows_of(pid: i32) -> Vec<Win> {
        all_windows().unwrap_or_default().into_iter().filter(|(p, _)| *p == pid).map(|(_, w)| w).collect()
    }

    /// Windows owned by `pid` whether or not they are on screen: an app started in the background, hidden, or whose windows sit on
    /// another Space has none on screen, but the window server can still photograph them by id.
    pub fn windows_of_any(pid: i32) -> Vec<Win> {
        windows(false).unwrap_or_default().into_iter().filter(|(p, _)| *p == pid).map(|(_, w)| w).collect()
    }
}

/// A photograph of one window: the PNG, its size in pixels, the window it shows, and (for a zoom) which part of
/// the window the picture is.
#[cfg(target_os = "macos")]
struct Capture { png: Vec<u8>, w_px: u32, h_px: u32, win: Win, crop: Option<deskhand_core::zoom::Crop> }

/// Photograph one window of an app, by its window id, so nothing in front of it or behind it is in the
/// picture and the app need not be in front. Shrunk (by `sips`) so the longer side is at most `max_side`
/// pixels, because a full retina window costs a model far more than it can use.
#[cfg(target_os = "macos")]
fn capture_window(app: &str, max_side: Option<u32>) -> Result<Capture, ErrorCode> { capture_window_part(app, max_side, None) }

/// `capture_window`, or with `rect` only that rectangle of the window (in window points from its top-left corner):
/// the photograph is of the window alone and is cut with `sips` before anything is shrunk, so the part keeps the
/// window's own resolution. A rectangle that is not inside the window is `invalid_input`, judged on the window's
/// size as the window server reports it, before anything is captured.
#[cfg(target_os = "macos")]
fn capture_window_part(app: &str, max_side: Option<u32>, rect: Option<&deskhand_core::ZoomRect>) -> Result<Capture, ErrorCode> {
    use std::process::{Command, Stdio};
    if !ax::screen_recording() { return Err(ErrorCode::PermissionDenied); }
    let pid = running_pid(app).ok_or(ErrorCode::NotFound)?;
    // the windows on screen; an app with none there (hidden, started in the background, on another Space) is photographed by the
    // window server all the same, so its windows are looked for again without the on-screen condition
    let mut hidden = false;
    let mut wins = cgwin::windows_of(pid);
    if pick_window(&wins).is_none() { wins = cgwin::windows_of_any(pid); hidden = true; }
    let win = pick_window(&wins).ok_or(ErrorCode::NotFound)?.clone();
    if let Some(r) = rect { r.check_in_window(win.w, win.h).map_err(|_| ErrorCode::InvalidInput)?; }
    let max_side = deskhand_core::zoom::max_side(max_side);
    let dir = private_temp_dir("deskhand-shot").map_err(|_| ErrorCode::Unavailable)?;
    let path = dir.join("w.png");
    let run = |cmd: &mut Command| cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
    let result = (|| {
        // -x no sound, -o no shadow, -l one window by id
        if !run(Command::new("screencapture").args(["-x", "-o", "-t", "png", "-l", &win.id.to_string()]).arg(&path)) {
            note_unavailable(app, "window capture failed (`screencapture`). Check Screen Recording permission and run deskhand doctor.");
            return Err(ErrorCode::Unavailable);
        }
        // the pixels-per-point of the picture is its size over the window's, so the window must be the size it was when the
        // picture was taken: read again now, and refused if it moved or resized meanwhile (a picture of a window in motion
        // has no scale that can be trusted)
        let after = (if hidden { cgwin::windows_of_any(pid) } else { cgwin::windows_of(pid) }).into_iter().find(|w| w.id == win.id).ok_or(ErrorCode::Conflict)?;
        if !geometry_unchanged(&win, &after) { return Err(ErrorCode::Conflict); }
        let (w, h) = png_size(&std::fs::read(&path).map_err(|_| ErrorCode::Unavailable)?).ok_or(ErrorCode::Unavailable)?;
        // a zoom: the cut is worked out on the picture's real size (a point is `w / win.w` pixels), widened to whole pixels
        let crop = match rect {
            None => None,
            Some(r) => {
                let c = r.crop(win.w, win.h, w, h).map_err(|_| ErrorCode::InvalidInput)?;
                if !run(Command::new("sips").args(sips_crop_args(&c)).arg(&path)) { return Err(ErrorCode::Unavailable); }
                Some(c)
            }
        };
        let (cw, ch) = crop.map_or((w, h), |c| (c.pw, c.ph));
        if cw.max(ch) > max_side && !run(Command::new("sips").args(["-Z", &max_side.to_string()]).arg(&path)) {
            return Err(ErrorCode::Unavailable);
        }
        let png = std::fs::read(&path).map_err(|_| ErrorCode::Unavailable)?;
        let (w_px, h_px) = png_size(&png).ok_or(ErrorCode::Unavailable)?;
        // what came out is what was asked for: the cut's size, or that shrunk to fit; anything else is not shown
        if let Some(c) = crop { if !deskhand_core::zoom::is_shrink_of(c.pw, c.ph, w_px, h_px, max_side) { return Err(ErrorCode::Unavailable); } }
        Ok(Capture { png, w_px, h_px, win: win.clone(), crop })
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// The main window of an app as a picture the model can look at.
#[cfg(target_os = "macos")]
fn screenshot_window(app: &str, max_side: Option<u32>) -> Result<Image, ErrorCode> {
    let c = capture_window(app, max_side)?;
    Ok(Image {
        width_px: c.w_px, height_px: c.h_px, origin_x: c.win.x, origin_y: c.win.y, width_pt: c.win.w, height_pt: c.win.h,
        scale: f64::from(c.w_px) / c.win.w, title: c.win.title.clone(), png_b64: deskhand_core::base64(&c.png),
    })
}

/// A rectangle of the main window of an app as a picture, at the window's own resolution (shrunk only if its longer
/// side passes `max_side`). The picture's geometry is the part's: its origin is the screen point of the part's
/// top-left corner, its size the part's in points, and `scale` the pixels per point it ended up with.
#[cfg(target_os = "macos")]
fn zoom_window(app: &str, rect: &deskhand_core::ZoomRect, max_side: Option<u32>) -> Result<Image, ErrorCode> {
    let c = capture_window_part(app, max_side, Some(rect))?;
    let crop = c.crop.ok_or(ErrorCode::Unavailable)?;
    Ok(Image {
        width_px: c.w_px, height_px: c.h_px, origin_x: c.win.x + crop.x_pt, origin_y: c.win.y + crop.y_pt, width_pt: crop.w_pt, height_pt: crop.h_pt,
        scale: f64::from(c.w_px) / crop.w_pt, title: c.win.title.clone(), png_b64: deskhand_core::base64(&c.png),
    })
}

/// A menu item from what accessibility says about one child of a menu or the menu bar. `None` for what is
/// not an item: a separator (no title) or anything that is not a menu (bar) item.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn menu_item_from(role: &str, title: Option<&str>, enabled: Option<bool>, cmd_char: Option<&str>, cmd_mods: Option<i64>, mark: Option<&str>, has_children: bool) -> Option<MenuItem> {
    if !matches!(role, "AXMenuItem" | "AXMenuBarItem") { return None; }
    let title = title?.trim();
    if title.is_empty() { return None; }
    Some(MenuItem {
        title: title.to_string(),
        enabled: enabled.unwrap_or(true),
        shortcut: cmd_char.filter(|c| !c.is_empty()).and_then(|c| deskhand_core::menu::shortcut_text(c, cmd_mods)),
        // an item with a submenu has exactly one child, the menu; one without has none
        submenu: has_children,
        mark: mark.filter(|m| !m.is_empty()).map(String::from),
    })
}

/// One level of a menu, each item with the element to go on from or to press.
#[cfg(target_os = "macos")]
type MenuLevel = Vec<(MenuItem, core_foundation::base::CFType)>;

/// A reader for `menu::walk` and `menu::list`: the items of the menu bar (`None`) or of the submenu of an
/// item, each with the element to go on from or to press. Reads only the level asked for, with one
/// cross-process call per item.
#[cfg(target_os = "macos")]
fn menu_reader(app: &str) -> Result<impl FnMut(Option<&core_foundation::base::CFType>) -> Result<MenuLevel, ErrorCode>, ErrorCode> {
    use core_foundation::boolean::CFBoolean;
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;
    let root = resolve(app, &[])?;
    Ok(move |parent: Option<&core_foundation::base::CFType>| {
        let container = match parent {
            None => ax::attr(&root, "AXMenuBar").ok_or(ErrorCode::NotFound)?, // an app with no menu bar
            Some(item) => match ax::children(item).into_iter().find(|c| ax::string_attr(c, "AXRole").as_deref() == Some("AXMenu")) {
                Some(m) => m,
                None => return Ok(vec![]),
            },
        };
        const ATTRS: [&str; 7] = ["AXRole", "AXTitle", "AXEnabled", "AXMenuItemCmdChar", "AXMenuItemCmdModifiers", "AXMenuItemMarkChar", "AXChildren"];
        Ok(ax::children(&container).into_iter().filter_map(|el| {
            let v = ax::multi(&el, &ATTRS);
            let text = |i: usize| v[i].as_ref().and_then(|x| x.downcast::<CFString>()).map(|s| s.to_string());
            let item = menu_item_from(
                text(0)?.as_str(), text(1).as_deref(),
                v[2].as_ref().and_then(|x| x.downcast::<CFBoolean>()).map(bool::from),
                text(3).as_deref(), v[4].as_ref().and_then(|x| x.downcast::<CFNumber>()).and_then(|n| n.to_i64()),
                text(5).as_deref(),
                v[6].as_ref().and_then(|x| x.downcast::<core_foundation::array::CFArray>()).is_some_and(|a| !a.is_empty()),
            )?;
            Some((item, el))
        }).collect())
    })
}

/// The items of one menu, reading only the menus on the way to it.
#[cfg(target_os = "macos")]
fn menu_list(app: &str, path: &[String]) -> Result<CapResult, ErrorCode> {
    let mut read = menu_reader(app)?;
    let (path, items) = deskhand_core::menu::list(path, &mut read).map_err(|e| e.code())?;
    Ok(CapResult::Menu { path, items })
}

/// Choose a menu item with `AXPress`, without opening the menu. Refuses a disabled item, a submenu and an
/// ambiguous title before pressing anything.
#[cfg(target_os = "macos")]
fn choose_menu(app: &str, path: &[String]) -> Result<Outcome, ErrorCode> {
    let mut read = menu_reader(app)?;
    let found = deskhand_core::menu::walk(path, deskhand_core::menu::Goal::Choose, &mut read).map_err(|e| e.code())?;
    if !ax::press(&found.handle) { return Err(ErrorCode::Unsupported); }
    let name = deskhand_core::menu::join(&found.path);
    Ok(Outcome::new(format!("chose {name} without opening the menu; the effect is not read back, so read the app to check (an app that only acts on a menu choice while in front ignores it)"), false))
}

/// Clipboard text through the system's own tools (no extra dependency, the same data every app sees).
#[cfg(target_os = "macos")]
fn clipboard_capability(req: &Capability) -> Result<CapResult, ErrorCode> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let read = || -> Result<String, ErrorCode> {
        let o = Command::new("pbpaste").args(["-Prefer", "txt"]).stdin(Stdio::null()).stderr(Stdio::null()).output().map_err(|_| {
            note_unavailable("", "clipboard command (`pbpaste`) failed. Check that the user pasteboard service is running.");
            ErrorCode::Unavailable
        })?;
        if !o.status.success() {
            note_unavailable("", "clipboard command (`pbpaste`) failed. Check that the user pasteboard service is running.");
            return Err(ErrorCode::Unavailable);
        }
        Ok(String::from_utf8_lossy(&o.stdout[..o.stdout.len().min(1_000_000)]).into_owned())
    };
    match req {
        Capability::ClipboardRead => Ok(CapResult::Text { text: read()? }),
        Capability::ClipboardWrite { text } => {
            let mut c = Command::new("pbcopy").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|_| {
                note_unavailable("", "clipboard command (`pbcopy`) failed. Check that the user pasteboard service is running.");
                ErrorCode::Unavailable
            })?;
            c.stdin.take().ok_or(ErrorCode::Unavailable)?.write_all(text.as_bytes()).map_err(|_| ErrorCode::Unavailable)?;
            if !c.wait().map(|s| s.success()).unwrap_or(false) {
                note_unavailable("", "clipboard command (`pbcopy`) failed. Check that the user pasteboard service is running.");
                return Err(ErrorCode::Unavailable);
            }
            let back = read()?;
            if back == *text { Ok(CapResult::Done { summary: format!("copied {} characters; read back and matches", text.chars().count()), verified: true }) }
            else { Err(ErrorCode::VerifyFailed) }
        }
        Capability::Screenshot { .. } | Capability::Zoom { .. } | Capability::Ocr { .. } | Capability::MenuList { .. } | Capability::Browser { .. } | Capability::Windows { .. } | Capability::OpenResource { .. } | Capability::FilePickerState { .. } | Capability::FilePickerChoose { .. } | Capability::ListDisplays => Err(ErrorCode::Unsupported), // ListDisplays, FilePicker*: handled in `capability`; OpenResource: `open_resource`; Browser: wave2/browser; Windows: wave3/windows; Ocr: wave4/ocr (the engine's pixel provider answers it)
    }
}

/// Hand an address or a path (already judged by the engine) to `open`: in the app named, or in the default one, without bringing it
/// forward unless `activate`. The argument starts with a scheme or a `/`, never a `-`, so `open` cannot read it as an option.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn open_resource(argument: &str, app: Option<&str>, activate: bool) -> Result<deskhand_core::CapResult, ErrorCode> {
    use std::process::{Command, Stdio};
    let ok_start = argument.starts_with('/') || argument.starts_with("http://") || argument.starts_with("https://") || argument.starts_with("mailto:");
    if !ok_start || argument.chars().any(char::is_control) { return Err(ErrorCode::InvalidInput); }
    let mut open = Command::new("/usr/bin/open");
    if !activate { open.arg("-g"); }
    if let Some(a) = app {
        if !launchable_name(a) { return Err(ErrorCode::InvalidInput); }
        open.args(["-a", a]);
    }
    open.arg(argument).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let ok = open.status().map_err(|_| ErrorCode::Unavailable)?.success();
    if !ok { return Err(if app.is_some() { ErrorCode::NotFound } else { ErrorCode::Unavailable }); } // `open` says no app has that name, or nothing opens this
    let what = deskhand_core::resource::describe_raw(argument);
    Ok(deskhand_core::CapResult::Done { summary: format!("opened {what} {} {}", match app { Some(a) => format!("in {a}"), None => "with the default app".to_string() }, if activate { "and activated it" } else { "in the background" }), verified: false })
}

/// The app Launch Services would open `argument` with, by its name (`Safari`, `Google Chrome`).
#[cfg(target_os = "macos")]
fn default_opener_of(argument: &str) -> Option<String> {
    use core_foundation::base::TCFType;
    use core_foundation::string::CFString;
    use core_foundation::url::CFURL;
    use core_foundation_sys::base::CFTypeRef;
    use core_foundation_sys::url::{CFURLCreateWithString, CFURLRef};
    #[link(name = "CoreServices", kind = "framework")]
    extern "C" {
        fn LSCopyDefaultApplicationURLForURL(url: CFURLRef, role_mask: u32, error: *mut CFTypeRef) -> CFURLRef;
    }
    let url = if argument.starts_with('/') {
        CFURL::from_path(argument, std::path::Path::new(argument).is_dir())?
    } else {
        let s = CFString::new(&encode_for_lookup(argument));
        // SAFETY: a null allocator is the default one, `s` outlives the call, and the result is owned (create rule)
        let raw = unsafe { CFURLCreateWithString(std::ptr::null(), s.as_concrete_TypeRef(), std::ptr::null()) };
        if raw.is_null() { return None; }
        unsafe { CFURL::wrap_under_create_rule(raw) }
    };
    // SAFETY: `url` is a valid CFURL for the call; kLSRolesAll is 0xFFFFFFFF; the error out-pointer is allowed to be null
    let app = unsafe { LSCopyDefaultApplicationURLForURL(url.as_concrete_TypeRef(), 0xFFFF_FFFF, std::ptr::null_mut()) };
    if app.is_null() { return None; }
    let app = unsafe { CFURL::wrap_under_create_rule(app) };
    app.to_path()?.file_stem().map(|n| n.to_string_lossy().into_owned())
}

/// The app Launch Services opens files of `argument`'s kind with, from its extension alone (the file need not be there: Launch
/// Services answers nothing for a URL of a missing file, error -10814): the extension's content type, then that type's default
/// app. `None` for an address, a name without an extension, or a kind no app opens.
#[cfg(target_os = "macos")]
fn default_opener_for_type_of(argument: &str) -> Option<String> {
    use core_foundation::base::TCFType;
    use core_foundation::string::CFString;
    use core_foundation::url::CFURL;
    use core_foundation_sys::base::CFTypeRef;
    use core_foundation_sys::string::CFStringRef;
    use core_foundation_sys::url::CFURLRef;
    #[link(name = "CoreServices", kind = "framework")]
    extern "C" {
        fn UTTypeCreatePreferredIdentifierForTag(tag_class: CFStringRef, tag: CFStringRef, conforming_to: CFStringRef) -> CFStringRef;
        fn LSCopyDefaultApplicationURLForContentType(content_type: CFStringRef, role_mask: u32, error: *mut CFTypeRef) -> CFURLRef;
    }
    if !argument.starts_with('/') { return None; }
    let ext = std::path::Path::new(argument).extension()?.to_str()?;
    if ext.is_empty() || ext.len() > 64 { return None; }
    let class = CFString::from_static_string("public.filename-extension"); // kUTTagClassFilenameExtension
    let tag = CFString::new(ext);
    // SAFETY: both strings outlive the call; a null `conforming_to` is allowed; the result is owned (create rule)
    let uti = unsafe { UTTypeCreatePreferredIdentifierForTag(class.as_concrete_TypeRef(), tag.as_concrete_TypeRef(), std::ptr::null()) };
    if uti.is_null() { return None; }
    let uti = unsafe { CFString::wrap_under_create_rule(uti) };
    // SAFETY: `uti` is a valid CFString for the call; kLSRolesAll is 0xFFFFFFFF; the error out-pointer may be null
    let app = unsafe { LSCopyDefaultApplicationURLForContentType(uti.as_concrete_TypeRef(), 0xFFFF_FFFF, std::ptr::null_mut()) };
    if app.is_null() { return None; }
    let app = unsafe { CFURL::wrap_under_create_rule(app) };
    app.to_path()?.file_stem().map(|n| n.to_string_lossy().into_owned())
}

/// `argument` as Core Foundation will read it as a URL: bytes it does not accept (non-ASCII, a space, a quote, `<`, `>`, a backslash, `^`,
/// a backtick, `{`, `|`, `}`) written as `%XX`; a `%` already there stays. `open` is more lenient than Core Foundation, so an address it opens
/// must not be one the lookup cannot read (the app that opens it would then be unknown).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn encode_for_lookup(argument: &str) -> String {
    let mut out = String::with_capacity(argument.len());
    for b in argument.bytes() {
        if b.is_ascii_graphic() && !matches!(b, b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}') { out.push(b as char); } else { out.push_str(&format!("%{b:02X}")); }
    }
    out
}

/// An app name `open -a` may be given: something a person would call an app, never an option or a path.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn launchable_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 128 && !name.starts_with('-') && !name.contains('/') && !name.chars().any(char::is_control)
}

/// The running process for an app called `name`: its process name, else the main process of the bundle
/// with that name (they differ: "Visual Studio Code" runs as `Code`). `Name#pid` is that one process.
#[cfg(target_os = "macos")]
fn running_pid(name: &str) -> Option<i32> { one_pid(name, find_running(name)) }

/// Start an app. Quietly by default: `open -g` asks not to activate it, and if it takes the front anyway
/// (some do, a second or two later) and the person has not touched the input, the front goes back to
/// what had it. With `activate` it is brought forward on purpose.
#[cfg(target_os = "macos")]
fn launch_app(app: &str, activate: bool) -> Result<Outcome, ErrorCode> {
    if !launchable_name(app) { return Err(ErrorCode::InvalidInput); }
    let previous = ax::front_pid();
    let found = find_running(app);
    if matches!(found, Found::Many(_)) { one_pid(app, found); return Err(ErrorCode::NotFound); } // several run: say which, start nothing
    let was_running = if let Found::One(p) = found { Some(p) } else { None };
    // `Name#pid` picks a process that runs; it never starts one
    if was_running.is_none() && deskhand_core::split_instance(app).1.is_some() { return Err(ErrorCode::NotFound); }
    if was_running.is_none() {
        // the name is a value of `-a`, never parsed as an option (checked by `launchable_name`)
        let ok = std::process::Command::new("open").args(["-g", "-a", app]).stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
        if !ok { return Err(ErrorCode::NotFound); } // `open` says no app has that name
    }
    let mut pid = was_running;
    for _ in 0..100 {
        if pid.is_some() { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
        pid = running_pid(app);
    }
    let pid = pid.ok_or(ErrorCode::Timeout)?;
    let exe = exe_name(pid).unwrap_or_else(|| app.to_string());
    let how = if was_running.is_some() { "was already running" } else { "started" };
    if activate {
        // never pull the front from under someone who is typing; the app is started either way
        if yield_to_human().is_err() {
            return Ok(Outcome::new(format!("{app} {how} as `{exe}` (pid {pid}); NOT brought forward because you are using the keyboard or mouse; use `{exe}` as the app name afterwards"), false).with_delivery("os"));
        }
        let front = bring_to_front(&format!("{exe} [pid {pid}]"));
        return Ok(Outcome::new(format!("{app} {how} as `{exe}` (pid {pid}); {}", if front { "in front; verified" } else { "could not be brought to the front" }), front).with_delivery("os"));
    }
    // Quiet start. Some apps show themselves a few seconds after they start (VS Code took 3 to 6 s), long
    // after this call would return, so a short guard thread watches for a while and undoes it only if the
    // person is not using the machine and has not gone somewhere else on their own.
    let guarded = was_running.is_none() && previous.is_some_and(|p| p != pid);
    if guarded { guard_quiet_launch(pid, previous.unwrap_or_default()); }
    let note = if guarded { format!("; if it comes forward by itself in the next {LAUNCH_GUARD_SECS} s the front goes back to what had it, unless you have used the keyboard or mouse") } else { String::new() };
    Ok(Outcome::new(format!("{app} {how} as `{exe}` (pid {pid}); use `{exe}` as the app name afterwards{note}"), true).with_delivery("os"))
}

/// How long a quietly started app is watched for coming forward on its own.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const LAUNCH_GUARD_SECS: u64 = 12;

/// What the guard does when it looks at the front: `Some(true)` hand the front back, `Some(false)` stop
/// watching (the person went somewhere else, or is using the machine), `None` keep watching.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn launch_guard_step(front: Option<i32>, launched: i32, previous: i32, idle: Option<f64>) -> Option<bool> {
    match front {
        Some(f) if f == launched => Some(idle.is_none_or(|s| s >= 1.0)),
        Some(f) if f != previous => Some(false), // the person moved to a third app: theirs to keep
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn guard_quiet_launch(launched: i32, previous: i32) {
    std::thread::spawn(move || {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(LAUNCH_GUARD_SECS);
        while std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(40));
            match launch_guard_step(ax::front_pid(), launched, previous, ax::user_idle_secs()) {
                Some(true) => { let _ = bring_to_front(&format!("{} [pid {previous}]", exe_name(previous).unwrap_or_default())); return; }
                Some(false) => return,
                None => {}
            }
        }
    });
}

/// `struct proc_bsdinfo` of a process as 32-bit words (`proc_pidinfo` with `PROC_PIDTBSDINFO`; 136 bytes, the fourth word
/// is the pid asked about, checked), or `None` when there is no such process or it cannot be read.
#[cfg(target_os = "macos")]
fn bsd_info(pid: i32) -> Option<[u32; 34]> {
    extern "C" { fn proc_pidinfo(pid: std::ffi::c_int, flavor: std::ffi::c_int, arg: u64, buffer: *mut std::ffi::c_void, buffersize: std::ffi::c_int) -> std::ffi::c_int; }
    const PROC_PIDTBSDINFO: std::ffi::c_int = 3;
    let mut buf = [0u32; 34];
    // SAFETY: the call writes at most `buffersize` bytes into `buf`.
    let n = unsafe { proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, buf.as_mut_ptr().cast(), std::mem::size_of_val(&buf) as std::ffi::c_int) };
    (n as usize == std::mem::size_of_val(&buf) && buf[3] == pid as u32).then_some(buf)
}

/// The parent of a process, from the kernel (the fifth word of its `proc_bsdinfo`).
#[cfg(target_os = "macos")]
fn ppid_of(pid: i32) -> Option<i32> { bsd_info(pid).map(|b| b[4] as i32) }

/// When a process started (seconds and microseconds, the last two 64-bit fields of its `proc_bsdinfo`).
#[cfg(target_os = "macos")]
fn start_time_of(pid: i32) -> Option<(u64, u64)> {
    let b = bsd_info(pid)?;
    let word = |i: usize| u64::from(b[i]) | (u64::from(b[i + 1]) << 32);
    Some((word(30), word(32)))
}

/// A process and every process above it, nearest first (at most 64).
#[cfg(target_os = "macos")]
fn chain_from(start: i32) -> Vec<deskhand_core::quit::ChainProc> {
    let mut out = vec![];
    let mut pid = start;
    for _ in 0..64 {
        if pid <= 0 { break; }
        out.push(deskhand_core::quit::ChainProc { pid, exe: exe_path(pid).unwrap_or_default() });
        match ppid_of(pid) { Some(p) if p != pid && p > 0 => pid = p, _ => break }
    }
    out
}

/// The process that runs deskhand and every process above it, nearest first: who may never be quit. When a client
/// has said which process it is (the MCP bridge of a daemon's session), the chain above that one follows: the app
/// that runs the agent is up there, not above the daemon.
#[cfg(target_os = "macos")]
fn own_chain(host_pids: &[u32]) -> Vec<deskhand_core::quit::ChainProc> { chain_with(host_pids, responsible_pid) }

/// `own_chain` with the system's attribution given as a function, so it is tested with answers of its own.
#[cfg(target_os = "macos")]
fn chain_with(host_pids: &[u32], responsible: impl Fn(i32) -> Option<i32>) -> Vec<deskhand_core::quit::ChainProc> {
    let mut starts = vec![std::process::id() as i32];
    starts.extend(host_pids.iter().filter(|h| **h > 0 && **h <= i32::MAX as u32).map(|h| *h as i32));
    let mut out: Vec<deskhand_core::quit::ChainProc> = vec![];
    for s in starts {
        // the parents, and the process the system holds responsible for it: a program that started itself under another
        // parent (a launcher that detached) is still attributed to the app that started it
        let attributed = responsible(s).into_iter().flat_map(chain_from);
        for p in chain_from(s).into_iter().chain(attributed) {
            if !out.iter().any(|q| q.pid == p.pid) { out.push(p); }
        }
    }
    out
}

/// The process macOS holds responsible for this one (`responsibility_get_pid_responsible_for_pid`, the attribution that
/// Activity Monitor and the privacy prompts use, which survives a detached child), or `None` where the system does not
/// have the call or has no answer. The call is not in a public header, so it is looked up by name at run time.
#[cfg(target_os = "macos")]
fn responsible_pid(pid: i32) -> Option<i32> {
    use std::ffi::{c_char, c_int, c_void};
    extern "C" { fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void; }
    const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
    // SAFETY: the symbol, if there, is `pid_t responsibility_get_pid_responsible_for_pid(pid_t)`.
    let f = unsafe { dlsym(RTLD_DEFAULT, c"responsibility_get_pid_responsible_for_pid".as_ptr()) };
    if f.is_null() { return None; }
    let f: extern "C" fn(c_int) -> c_int = unsafe { std::mem::transmute(f) };
    let r = f(pid);
    (r > 0 && r != pid).then_some(r)
}

/// Which process a quit was judged for: its path and when it started, so that "the same process" can be told from
/// another program that was given the pid later.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct ProcIdent { pid: i32, exe: String, start: (u64, u64) }

/// What one look at a pid found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum Seen {
    /// The kernel says there is no such process (`ESRCH`).
    Absent,
    /// The look failed for another reason (a permission, a busy table): nothing is known.
    Unreadable,
    Present { start: Option<(u64, u64)> },
}

/// Whether the process in `id` is known to be gone: no such process, or the pid now has another start time (another
/// process was given it, or the same program started again). Only the pid and the start time decide: a path follows an
/// app that was renamed or replaced while it ran, and a process whose start time cannot be read is not shown to be gone.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_gone(seen: &Seen, id: &ProcIdent) -> bool {
    match seen {
        Seen::Absent => true,
        Seen::Unreadable => false,
        Seen::Present { start } => start.is_some_and(|s| s != id.start),
    }
}

#[cfg(target_os = "macos")]
impl ProcIdent {
    fn of(pid: i32) -> Option<Self> { Some(Self { pid, exe: exe_path(pid)?, start: start_time_of(pid)? }) }
}

/// Look at a pid now: `Absent` only when the kernel says `ESRCH`.
#[cfg(target_os = "macos")]
fn probe_pid(pid: i32) -> Seen {
    extern "C" { fn proc_pidpath(pid: std::ffi::c_int, buffer: *mut std::ffi::c_void, buffersize: u32) -> std::ffi::c_int; }
    let mut buf = vec![0u8; 4096];
    // SAFETY: proc_pidpath writes at most `buffersize` bytes into `buf`.
    let n = unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    let errno = std::io::Error::last_os_error().raw_os_error();
    let start = start_time_of(pid);
    if n > 0 || start.is_some() { return Seen::Present { start }; }
    if errno == Some(3) { Seen::Absent } else { Seen::Unreadable } // 3 is ESRCH
}

/// Every name a process goes by for the list of system components: its bundle identifier, every app bundle around its
/// executable and the executable's own name.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn judged_names(bundle_id: Option<String>, exe: Option<&str>) -> Vec<String> {
    let mut names: Vec<String> = bundle_id.into_iter().collect();
    if let Some(e) = exe {
        names.extend(bundle_names(e));
        names.extend(std::path::Path::new(e).file_name().map(|f| f.to_string_lossy().into_owned()));
    }
    names
}

/// Why this process may not be quit, or `None`: a system component (by its bundle identifier, its process name or any
/// bundle name around it), deskhand's own process, or an app that runs the agent (see `deskhand_core::quit`).
#[cfg(target_os = "macos")]
fn judge_quit(pid: i32, host_pids: &[u32]) -> Option<String> {
    let exe = exe_path(pid);
    let names = judged_names(cocoa::bundle_id(pid), exe.as_deref());
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    if deskhand_core::quit::hard_denied(&refs) { return Some(deskhand_core::quit::hard_deny_detail()); }
    deskhand_core::quit::protected(pid, exe.as_deref(), &own_chain(host_pids))
}

/// Why this app may not be quit, or `None` (the engine asks this before it spends anything).
#[cfg(target_os = "macos")]
fn quit_refusal_of(app: &str, host_pids: &[u32]) -> Option<String> {
    judge_quit(running_pid(app)?, host_pids)
}

/// What asking an app to quit came to, as the answer of the call: only an accepted request is waited for.
#[cfg(target_os = "macos")]
fn terminate_result(t: cocoa::Terminate) -> Result<(), ErrorCode> {
    match t {
        cocoa::Terminate::NotAnApp => Err(ErrorCode::NotFound),
        cocoa::Terminate::NotRegular => Err(ErrorCode::Unsupported),
        cocoa::Terminate::Asked(false) => Err(ErrorCode::Conflict), // the system took no request: waiting would only wait
        cocoa::Terminate::Asked(true) => Ok(()),
    }
}

/// Resolve the app to a process, once, and judge that process; what comes back is the process that was judged.
#[cfg(target_os = "macos")]
fn prepare_quit(app: &str, host_pids: &[u32]) -> Result<ProcIdent, ErrorCode> {
    let pid = running_pid(app).ok_or(ErrorCode::NotFound)?;
    let id = ProcIdent::of(pid).ok_or(ErrorCode::NotFound)?;
    if judge_quit(pid, host_pids).is_some() { return Err(ErrorCode::PolicyBlocked); }
    Ok(id)
}

/// The request, to the process that was judged and to nothing else: its path and start time are looked at again
/// immediately before, and a process that is not the one judged (the pid was taken by another program) is `conflict`.
#[cfg(target_os = "macos")]
fn terminate_checked(id: &ProcIdent) -> Result<(), ErrorCode> {
    if ProcIdent::of(id.pid).as_ref() != Some(id) { return Err(ErrorCode::Conflict); }
    terminate_result(cocoa::terminate(id.pid))
}

/// Ask an app to quit and wait to see whether it did. Never a force: only the system's own request is sent. The
/// app is resolved to a process once; that process is judged (system components, deskhand's chain, the session's
/// client's chain), and just before the request its path and start time are looked at again and must be what was judged.
/// The person is waited for first, whichever app it is. The result is `verified` only when that process is gone at the end of
/// the wait; one that is still there (an unsaved-document sheet, an app that declines) is `verify_failed`, said as
/// `still_running` by the engine; Escape twice during the wait ends it at once.
#[cfg(target_os = "macos")]
fn quit_app(app: &str, host_pids: &[u32]) -> Result<Outcome, ErrorCode> {
    if !launchable_name(app) { return Err(ErrorCode::InvalidInput); }
    // ending an app under the person's hands is the same as taking the keyboard from them, whichever app it is
    yield_to_human()?;
    let id = prepare_quit(app, host_pids)?;
    let pid = id.pid;
    terminate_checked(&id)?;
    let t = std::time::Instant::now();
    let waited = deskhand_core::quit::wait(
        deskhand_core::quit::WAIT_MS, 50,
        || if stop_monitor::pending() { deskhand_core::quit::Probe::Stopped } else if is_gone(&probe_pid(pid), &id) { deskhand_core::quit::Probe::Gone } else { deskhand_core::quit::Probe::Running },
        || t.elapsed().as_millis() as u64,
        |ms| std::thread::sleep(std::time::Duration::from_millis(ms)),
    );
    match waited {
        deskhand_core::quit::Waited::Exited(ms) => Ok(Outcome::new(format!("{app} quit (pid {pid}); it exited after {ms} ms; verified"), true).with_delivery("os")),
        deskhand_core::quit::Waited::Stopped => Err(ErrorCode::Stopped),
        deskhand_core::quit::Waited::TimedOut => Err(ErrorCode::VerifyFailed),
    }
}

/// Bring an app to the front on purpose, and check that it is there.
#[cfg(target_os = "macos")]
fn activate_app(app: &str) -> Result<Outcome, ErrorCode> {
    if !ax::trusted() { return Err(ErrorCode::PermissionDenied); }
    let pid = running_pid(app).ok_or(ErrorCode::NotFound)?;
    let exe = exe_name(pid).unwrap_or_default();
    yield_to_human()?; // taking the front while the person is typing would send their keystrokes elsewhere
    if bring_to_front(&format!("{exe} [pid {pid}]")) {
        Ok(Outcome::new(format!("{app} is in front; verified"), true).with_delivery("os"))
    } else {
        Err(ErrorCode::VerifyFailed)
    }
}

/// `text` with `len` UTF-16 units from `at` replaced by `ins`: what a text field holds after an insert at
/// its caret. `None` if the range is outside the text or cuts a character in half.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn splice_utf16(old: &str, at: usize, len: usize, ins: &str) -> Option<String> {
    let u: Vec<u16> = old.encode_utf16().collect();
    let end = at.checked_add(len)?;
    if end > u.len() { return None; }
    let mut out: Vec<u16> = u[..at].to_vec();
    out.extend(ins.encode_utf16());
    out.extend_from_slice(&u[end..]);
    String::from_utf16(&out).ok().filter(|_| String::from_utf16(&u[..at]).is_ok() && String::from_utf16(&u[end..]).is_ok())
}

/// Hold until the person has stopped using the keyboard and mouse, for at most five seconds.
/// Input from us must never be mixed into their keystrokes (it would land in the wrong place or turn their
/// shortcut into something else), so after the wait we give up and send nothing. The rule itself (idle at
/// least 0.35 s, wait up to 5 s) lives in the core, shared with the Windows and Linux backends; here it is
/// fed the system idle time.
#[cfg(target_os = "macos")]
fn yield_to_human() -> Result<(), ErrorCode> { deskhand_core::yield_to_human(ax::user_idle_secs) }

/// US-layout key codes (the codes are positions on the keyboard, so a shortcut on another layout may
/// press a different letter; plain text does not depend on this because it goes as characters).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn mac_keycode(key: Key) -> Option<u16> {
    Some(match key {
        Key::Named(n) => match n {
            Named::Return => 36, Named::Tab => 48, Named::Space => 49, Named::Backspace => 51, Named::Escape => 53,
            Named::Delete => 117, Named::Home => 115, Named::End => 119, Named::PageUp => 116, Named::PageDown => 121,
            Named::Left => 123, Named::Right => 124, Named::Down => 125, Named::Up => 126,
            Named::F(n) => *[122u16, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111].get(usize::from(n).checked_sub(1)?)?,
        },
        Key::Char(c) => match c {
            'a' => 0, 's' => 1, 'd' => 2, 'f' => 3, 'h' => 4, 'g' => 5, 'z' => 6, 'x' => 7, 'c' => 8, 'v' => 9,
            'b' => 11, 'q' => 12, 'w' => 13, 'e' => 14, 'r' => 15, 'y' => 16, 't' => 17,
            '1' => 18, '2' => 19, '3' => 20, '4' => 21, '6' => 22, '5' => 23, '=' => 24, '9' => 25, '7' => 26,
            '-' => 27, '8' => 28, '0' => 29, ']' => 30, 'o' => 31, 'u' => 32, '[' => 33, 'i' => 34, 'p' => 35,
            'l' => 37, 'j' => 38, '\'' => 39, 'k' => 40, ';' => 41, '\\' => 42, ',' => 43, '/' => 44,
            'n' => 45, 'm' => 46, '.' => 47, '`' => 50,
            _ => return None,
        },
    })
}

/// Whether a chord only works when its app is in front: command shortcuts, which go through the menu bar.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn needs_front(m: Mods) -> bool { m.cmd }

/// CGEvent modifier flags.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn mac_flags(m: Mods) -> u64 {
    (if m.cmd { 0x100000 } else { 0 }) | (if m.shift { 0x20000 } else { 0 }) | (if m.ctrl { 0x40000 } else { 0 }) | (if m.alt { 0x80000 } else { 0 })
}

/// The element that has the keyboard focus in an app.
#[cfg(target_os = "macos")]
fn focused_element(app: &str) -> Result<(i32, core_foundation::base::CFType), ErrorCode> {
    if !ax::trusted() { return Err(ErrorCode::PermissionDenied); }
    let pid = pid_of(app).ok_or(ErrorCode::NotFound)?;
    let root = ax::app_root(pid).ok_or(ErrorCode::NotFound)?;
    let el = ax::attr(&root, "AXFocusedUIElement").ok_or(ErrorCode::NotFound)?;
    Ok((pid, el))
}

/// What `type_at_caret` sends as key events: runs of characters (as few UTF-16 units at a time as the event
/// carries), and the keys that end a line or move on.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
enum TypeStep { Chars(Vec<u16>), Key(u16) }

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const KEY_RETURN: u16 = 36;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const KEY_TAB: u16 = 48;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MAX_CHUNK_UNITS: usize = 16;
/// How long to wait, after Return or Tab, for the keyboard focus to show where it went.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const FOCUS_POLL_MS: u64 = 400;

/// How one character is sent as a key event.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharKind { Plain, Key(u16), Refused }

/// Newlines of every kind are the Return key and a tab is Tab (both can move the keyboard focus); any other
/// control character has no safe meaning as a typed character, so it is refused instead of being sent.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn char_kind(c: char) -> CharKind {
    match c {
        '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => CharKind::Key(KEY_RETURN),
        '\t' => CharKind::Key(KEY_TAB),
        c if c.is_control() => CharKind::Refused,
        _ => CharKind::Plain,
    }
}

/// The text as key-event steps: a line break (`\r\n` is one) is Return, a tab is Tab, everything else is
/// chunked. `None` if the text holds a control character that cannot be typed.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn typing_steps(text: &str) -> Option<Vec<TypeStep>> {
    let mut steps = vec![];
    let mut chunk: Vec<u16> = vec![];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match char_kind(c) {
            CharKind::Refused => return None,
            CharKind::Key(code) => {
                if c == '\r' && chars.peek() == Some(&'\n') { chars.next(); }
                if !chunk.is_empty() { steps.push(TypeStep::Chars(std::mem::take(&mut chunk))); }
                steps.push(TypeStep::Key(code));
            }
            CharKind::Plain => {
                let mut b = [0u16; 2];
                let units = c.encode_utf16(&mut b);
                if chunk.len() + units.len() > MAX_CHUNK_UNITS { steps.push(TypeStep::Chars(std::mem::take(&mut chunk))); }
                chunk.extend_from_slice(units);
            }
        }
    }
    if !chunk.is_empty() { steps.push(TypeStep::Chars(chunk)); }
    Some(steps)
}

/// Why typing stops after Return or Tab.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopWhy {
    /// The focus did not settle on a control that is known to be where the text should go.
    NotSettled,
    /// The focus is in a password field.
    Secure,
    /// The focus is in something that is not a text control (a button, a list, a window).
    NotEditable,
}

/// Roles that take typed text. Anything else after a focus-moving key is not where the rest should go.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn editable_text_role(role: &str) -> bool { matches!(role, "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField") }

/// Whether typing may go on after `key` was sent while `role_before` had the focus. `moved`: the focus left that
/// control and stayed on one element (`role_now`, `secure`) for two reads 20 ms apart. The focus moving is the
/// normal case for Tab. Not moving is only safe to accept where Return cannot move it (a multi-line text area
/// keeps it and takes a newline); anywhere else it may just not have moved *yet*, so the rest is not sent.
/// Wherever it is, it must be a text control and not a password field.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn focus_verdict(key: u16, role_before: &str, moved: bool, role_now: &str, secure: bool, allow_secure: bool) -> Result<(), StopWhy> {
    let stays_put_by_design = key == KEY_RETURN && role_before == "AXTextArea";
    if !moved && !stays_put_by_design { return Err(StopWhy::NotSettled); }
    if secure && !allow_secure { return Err(StopWhy::Secure); }
    if secure { return Ok(()); }
    if !editable_text_role(role_now) { return Err(StopWhy::NotEditable); }
    Ok(())
}

/// How many characters of the text the steps up to `done` stand for (a Key is one).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn typed_chars(steps: &[TypeStep], done: usize) -> usize {
    steps[..done].iter().map(|s| match s { TypeStep::Chars(u) => String::from_utf16_lossy(u).chars().count(), TypeStep::Key(_) => 1 }).sum()
}

/// Whether the focused control must be read again before step `i`: the step before it was Return or Tab,
/// which can move the keyboard focus (into a password field, say) in the middle of the text.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn recheck_before(steps: &[TypeStep], i: usize) -> bool { i > 0 && matches!(steps[i - 1], TypeStep::Key(_)) }

/// After Return or Tab was sent while `cur` had the focus: wait (up to `FOCUS_POLL_MS`) until the focus is on some
/// other element and has stayed on that same element for two reads 20 ms apart. `None` if it never settled
/// elsewhere in that time (it did not move, or it was still moving).
#[cfg(target_os = "macos")]
fn focus_after_key(app: &str, cur: &core_foundation::base::CFType) -> Option<core_foundation::base::CFType> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(FOCUS_POLL_MS);
    let mut candidate: Option<core_foundation::base::CFType> = None;
    loop {
        match focused_element(app) {
            Ok((_, now)) if now != *cur => {
                if candidate.as_ref() == Some(&now) { return Some(now); }
                candidate = Some(now);
            }
            _ => candidate = None,
        }
        if std::time::Instant::now() >= deadline { return None; }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Insert text at the caret of the app's focused control. First through accessibility (replaces the
/// selection, keeps undo and rich text, read back exactly); if the control refuses, as key events typed
/// as characters. Held back while the person is using the keyboard or mouse.
#[cfg(target_os = "macos")]
fn type_at_caret(app: &str, text: &str) -> Result<Outcome, ErrorCode> {
    if text.is_empty() { return Err(ErrorCode::InvalidInput); }
    let (pid, el) = focused_element(app)?;
    let f = ax::facts(&el);
    if is_secure(&f.role, f.subrole.as_deref()) { return Err(ErrorCode::Unsupported); } // passwords are for the human
    yield_to_human()?;
    let old = ax::string_attr(&el, "AXValue");
    // what Undo needs: where the control is, and the whole value before and after (only where both were read)
    let record = |before: &str, after: &str| UndoRecord::new(element_path(&el).unwrap_or_default(), f.role.clone(), pick_label(f.title.clone(), f.description.clone()), before, after);
    // tier 1: accessibility insert, when the control exposes its value and its selection
    if let (Some(old), Some((at, len))) = (old.as_deref(), ax::selected_range(&el)) {
        if let Some(want) = splice_utf16(old, at, len, text) {
            if ax::set_string(&el, "AXSelectedText", text) {
                match ax::string_attr(&el, "AXValue") {
                    Some(v) if v == want => {
                        return Ok(Outcome::new(format!("typed {} characters at the caret; verified", text.chars().count()), true)
                            .with_diff(snippet(old, 200), snippet(&v, 200)).with_delivery("ax").with_undo(record(old, &v)));
                    }
                    Some(v) if v != old => return Err(ErrorCode::VerifyFailed), // it changed, but not as asked
                    _ => {} // ignored: fall through to events
                }
            }
        }
    }
    // tier 2: key events carrying the characters; a newline is the Return key and a tab the Tab key. Those two
    // can move the keyboard focus, so before anything is sent after one the focused control is read again, and
    // a password field there ends the typing: the first check (above) only covered where the text started.
    let Some(steps) = typing_steps(text) else { return Err(ErrorCode::InvalidInput) }; // a control character: nothing is sent
    let total = typed_chars(&steps, steps.len());
    let stopped = |done: usize, why: &str| Ok(Outcome::new(format!("typed {} of {total} characters as key events, then stopped: {why}; the rest was not sent", typed_chars(&steps, done)), false).with_delivery("event"));
    let (mut cur, mut cur_role) = (el.clone(), f.role.clone());
    let mut last_key: Option<u16> = None;
    for (i, step) in steps.iter().enumerate() {
        if let (true, Some(key)) = (recheck_before(&steps, i), last_key) {
            // the key may not have moved the focus yet: wait for it to leave the control the key went to and
            // to stay on one element, then judge where it is
            let moved = focus_after_key(app, &cur);
            let now = moved.as_ref().unwrap_or(&cur);
            let f = ax::facts(now);
            if let Err(why) = focus_verdict(key, &cur_role, moved.is_some(), &f.role, is_secure(&f.role, f.subrole.as_deref()), false) {
                return stopped(i, match why {
                    StopWhy::NotSettled => "the focus had not moved after Return or Tab within 400 ms, so deskhand could not tell where the rest would go",
                    StopWhy::Secure => "the focus moved into a password field (passwords are for the person)",
                    StopWhy::NotEditable => "the focus moved to something that is not a text field",
                });
            }
            if let Some(m) = moved { cur_role = f.role.clone(); cur = m; }
        }
        yield_to_human()?;
        // the focus is looked at once more right before a key goes out after Return or Tab: a late move that came
        // after the settle window must not get the text either
        if recheck_before(&steps, i) {
            match focused_element(app) {
                Ok((_, now)) if now == cur => {}
                _ => return stopped(i, "the focus changed again just before the next key"),
            }
        }
        let sent = match step {
            TypeStep::Chars(units) => ax::post_key(pid, 0, 0, Some(units)),
            TypeStep::Key(code) => ax::post_key(pid, *code, 0, None),
        };
        if !sent { return Err(ErrorCode::Unavailable); }
        last_key = match step { TypeStep::Key(code) => Some(*code), TypeStep::Chars(_) => None };
        if matches!(step, TypeStep::Chars(_)) { std::thread::sleep(std::time::Duration::from_millis(4)); }
    }
    std::thread::sleep(std::time::Duration::from_millis(40));
    let new = ax::string_attr(&el, "AXValue");
    let n = text.chars().count();
    match (old, new) {
        (Some(o), Some(v)) if v != o && v.contains(text.trim_end_matches(['\n', '\r'])) =>
            Ok(Outcome::new(format!("typed {n} characters as key events; the value now contains them; verified"), true).with_diff(snippet(&o, 200), snippet(&v, 200)).with_delivery("event").with_undo(record(&o, &v))),
        (Some(_), Some(_)) => Ok(Outcome::new(format!("typed {n} characters as key events; the value does not show them (the app may have ignored background input)"), false).with_delivery("event")),
        _ => Ok(Outcome::new(format!("typed {n} characters as key events; the control has no readable value, so not read back"), false).with_delivery("event")),
    }
}

// ---- r4.5 secrets ----
/// Whether any of these roles (an element and its ancestors) is a web page's content area.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn roles_have_web_area(roles: &[&str]) -> bool { roles.contains(&"AXWebArea") }

/// Whether the element sits inside a web page (a browser tab or an app's embedded web view).
#[cfg(target_os = "macos")]
fn inside_web_content(el: &core_foundation::base::CFType) -> bool {
    let mut roles: Vec<String> = vec![];
    let mut cur = el.clone();
    for _ in 0..40 {
        let Some(parent) = ax::attr(&cur, "AXParent") else { break };
        roles.push(ax::string_attr(&parent, "AXRole").unwrap_or_default());
        cur = parent;
    }
    let refs: Vec<&str> = roles.iter().map(String::as_str).collect();
    roles_have_web_area(&refs)
}

/// Whether typing these steps would press a key that can move the focus (Return, Tab).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn secret_moves_focus(steps: &[TypeStep]) -> bool { steps.iter().any(|s| matches!(s, TypeStep::Key(_))) }

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn wipe_steps_early(steps: &mut [TypeStep]) {
    for s in steps {
        if let TypeStep::Chars(units) = s {
            for u in units.iter_mut() { unsafe { std::ptr::write_volatile(u, 0); } }
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Type a secret at the caret. Same delivery as `type_at_caret` (accessibility insert, else key events,
/// held while the person is at the keyboard), with two differences: a secure text field is allowed, and
/// anything that is not a text field or a secure text field is refused. The outcome is one of three tokens
/// (`verified`, `unverified`, `not read back`); the value is never copied into it.
#[cfg(target_os = "macos")]
fn type_secret_at_caret(app: &str, secret: &deskhand_core::Secret) -> Result<Outcome, ErrorCode> {
    let text = secret.as_str();
    if text.is_empty() { return Err(ErrorCode::InvalidInput); }
    let (pid, el) = focused_element(app)?;
    let f = ax::facts(&el);
    if !deskhand_core::accepts_secret(&f.role, f.subrole.as_deref()) { return Err(ErrorCode::Unsupported); }
    // A password field inside a web page belongs to whatever site the page is, and the page's address is not
    // known here: a page the agent was steered to would receive the secret. Not typed into web content at all.
    if inside_web_content(&el) { return Err(ErrorCode::Unsupported); }
    yield_to_human()?;
    // the wait can be long: the focus is judged again after it, on the same terms, before anything goes out
    match focused_element(app) {
        Ok((_, now)) if now == el && { let nf = ax::facts(&now); deskhand_core::accepts_secret(&nf.role, nf.subrole.as_deref()) } => {}
        _ => return Err(ErrorCode::Unsupported),
    }
    let mut old = ax::string_attr(&el, "AXValue");
    // counted here, before any wipe of `old`: every judgement below (read-back, the empty-field write) takes this length,
    // never `old` itself, which the write path wipes (to empty) as soon as it has used it
    let old_len = old.as_ref().map(|s| s.chars().count());
    let nchars = text.chars().count();
    if let (Some(old_s), Some((at, len))) = (old.as_deref(), ax::selected_range(&el)) {
        if let Some(mut want) = splice_utf16(old_s, at, len, text) {
            let want_len = want.chars().count();
            deskhand_core::wipe_string(&mut want);
            if ax::set_string(&el, "AXSelectedText", text) {
                if let Some(mut v) = ax::string_attr(&el, "AXValue") {
                    let got = v.chars().count();
                    deskhand_core::wipe_string(&mut v);
                    if let Some(s) = old.as_mut() { deskhand_core::wipe_string(s); }
                    if got == want_len {
                        // verified only when the value grew by the secret's length (a replaced selection did not)
                        let by = old_len.is_some_and(|n| got == n + nchars);
                        return Ok(Outcome::new(if by { "verified" } else { "unverified" }, by).with_delivery("ax"));
                    }
                    if old_len.is_some_and(|n| got != n) {
                        return Ok(Outcome::new("unverified", false).with_delivery("ax"));
                    }
                }
            }
        }
    }
    // An empty secure field takes the secret as its value: it ignores a write of its selected text (above), and keys
    // posted to an app behind the front one never reach it, so typing would go out and land nowhere. Nothing reads
    // a secure field back, so the answer says `not read back` (see `deskhand_core::secret_as_value`).
    if deskhand_core::secret_as_value(&f.role, f.subrole.as_deref(), old_len, ax::selected_range(&el), ax::settable(&el, "AXValue")) {
        if let Some(s) = old.as_mut() { deskhand_core::wipe_string(s); }
        if ax::set_string(&el, "AXValue", text) {
            return Ok(Outcome::new("not read back", false).with_delivery("ax"));
        }
    }
    if let Some(s) = old.as_mut() { deskhand_core::wipe_string(s); }
    let Some(mut steps) = typing_steps(text) else { return Err(ErrorCode::InvalidInput); };
    // A Tab or a newline in a secret would move the focus mid-way and the rest would go wherever it lands.
    // A secret that needs one is not typed by this tool at all.
    if secret_moves_focus(&steps) {
        wipe_steps_early(&mut steps);
        return Err(ErrorCode::InvalidInput);
    }
    let wipe_steps = |steps: &mut [TypeStep]| {
        for s in steps {
            if let TypeStep::Chars(units) = s {
                for u in units.iter_mut() { unsafe { std::ptr::write_volatile(u, 0); } }
            }
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    };
    let (mut cur, mut cur_role) = (el.clone(), f.role.clone());
    let mut last_key: Option<u16> = None;
    for (i, step) in steps.iter().enumerate() {
        if let (true, Some(key)) = (recheck_before(&steps, i), last_key) {
            let moved = focus_after_key(app, &cur);
            let now = moved.as_ref().unwrap_or(&cur);
            let now_f = ax::facts(now);
            if focus_verdict(key, &cur_role, moved.is_some(), &now_f.role, is_secure(&now_f.role, now_f.subrole.as_deref()), true).is_err() {
                wipe_steps(&mut steps);
                return Ok(Outcome::new("unverified", false).with_delivery("event"));
            }
            if let Some(m) = moved { cur_role = now_f.role; cur = m; }
        }
        if yield_to_human().is_err() {
            wipe_steps(&mut steps);
            return Err(ErrorCode::UserActive);
        }
        // right before every chunk: still the same element, and still a secure field
        match focused_element(app) {
            Ok((_, now)) if now == cur && { let nf = ax::facts(&now); deskhand_core::accepts_secret(&nf.role, nf.subrole.as_deref()) } => {}
            _ => { wipe_steps(&mut steps); return Ok(Outcome::new("unverified", false).with_delivery("event")); }
        }
        let sent = match step {
            TypeStep::Chars(units) => ax::post_key(pid, 0, 0, Some(units)),
            TypeStep::Key(code) => ax::post_key(pid, *code, 0, None),
        };
        if !sent { wipe_steps(&mut steps); return Err(ErrorCode::Unavailable); }
        last_key = match step { TypeStep::Key(code) => Some(*code), TypeStep::Chars(_) => None };
        if matches!(step, TypeStep::Chars(_)) { std::thread::sleep(std::time::Duration::from_millis(4)); }
    }
    wipe_steps(&mut steps);
    std::thread::sleep(std::time::Duration::from_millis(40));
    let new_len = ax::string_attr(&el, "AXValue").map(|mut v| {
        let n = v.chars().count();
        deskhand_core::wipe_string(&mut v);
        n
    });
    match (old_len, new_len) {
        (Some(o), Some(n)) if n == o + nchars => Ok(Outcome::new("verified", true).with_delivery("event")),
        (Some(_), Some(_)) => Ok(Outcome::new("unverified", false).with_delivery("event")),
        _ => Ok(Outcome::new("not read back", false).with_delivery("event")),
    }
}
// ---- end r4.5 secrets ----

/// Press one key or chord in an app without bringing it forward. Plain characters are refused in password
/// fields. The effect of a key cannot be read back in general, so the result says so; if the focused
/// control's value changed it says that.
#[cfg(target_os = "macos")]
fn press_chord(app: &str, spec: &str) -> Result<Outcome, ErrorCode> {
    let chord = deskhand_core::parse_chord(spec).ok_or(ErrorCode::InvalidInput)?;
    let (pid, el) = focused_element(app).map(|(p, e)| (p, Some(e))).or_else(|e| {
        // a key with no text in it (Escape, Return, an arrow) can go to an app with nothing focused
        if chord.types_text() { Err(e) } else { pid_of(app).map(|p| (p, None)).ok_or(e) }
    })?;
    // with a secure field in the focus only moving and submitting keys go out: not characters, and not paste,
    // cut, undo or delete either (`ctrl/cmd+v` would put the clipboard into a password)
    match el.as_ref() {
        Some(e) => {
            let f = ax::facts(e);
            if is_secure(&f.role, f.subrole.as_deref()) && !deskhand_core::password_safe_chord(&chord) { return Err(ErrorCode::Unsupported); }
        }
        None if chord.types_text() => return Err(ErrorCode::NotFound),
        None => {}
    }
    // Command shortcuts are looked up in the menu bar of the app that is in front, so posted to an app
    // in the background they do nothing (measured: cmd+a and cmd+z were ignored by a background TextEdit,
    // while plain keys and arrows worked). Say so instead of claiming a press.
    if needs_front(chord.mods) && ax::front_pid() != Some(pid) { return Err(ErrorCode::ForegroundRequired); }
    let flags = mac_flags(chord.mods);
    let (code, unicode): (u16, Option<Vec<u16>>) = match mac_keycode(chord.key) {
        Some(c) => (c, None),
        // a character with no key on a US keyboard can still be typed, but not as a shortcut
        None => match chord.key {
            Key::Char(c) if !chord.mods.is_shortcut() => (0, Some(c.to_string().encode_utf16().collect())),
            _ => return Err(ErrorCode::Unsupported),
        },
    };
    yield_to_human()?;
    let before = el.as_ref().and_then(|e| ax::string_attr(e, "AXValue"));
    if !ax::post_key(pid, code, flags, unicode.as_deref()) { return Err(ErrorCode::Unavailable); }
    std::thread::sleep(std::time::Duration::from_millis(40));
    let after = el.as_ref().and_then(|e| ax::string_attr(e, "AXValue"));
    let changed = matches!((&before, &after), (Some(b), Some(a)) if a != b);
    let mut o = Outcome::new(
        if changed { format!("pressed {spec}; the focused control's value changed; effect otherwise not read back") }
        else { format!("pressed {spec}; effect not read back") },
        false,
    ).with_delivery("event");
    if let (true, Some(b), Some(a)) = (changed, before, after) { o = o.with_diff(snippet(&b, 200), snippet(&a, 200)); }
    Ok(o)
}

// ---- pointer actions --------------------------------------------------------------------------------
//
// Delivery is CGEvent posted to the target process (`CGEventPostToPid`), never to the HID event tap and
// never with a cursor warp, so the real cursor is not moved by us (the cursor position is neither read nor
// restored: there is nothing to restore). That the pid-posted events leave the real cursor where it was is
// the documented behaviour of posting to a process; it has not been checked live in this change.

/// Windows at or above this level are the system's cursor image, not content: never what a click lands on.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const CURSOR_LEVEL: i32 = 2_147_483_630;

/// A window as the window server stacks them: front to back in the list that holds these.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq)]
struct StackWin { pid: i32, layer: i32, alpha: f64, rect: Rect }

/// What is topmost at a screen point.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    /// A window of the target app.
    Ours,
    /// No window at all there (off every display, or only the desktop).
    Nobody,
    /// A window of another process is on top of any window of ours.
    Covered(i32),
}

/// Which window is topmost at (x, y), from the window list in front-to-back order. Fully transparent,
/// zero-size and cursor-level windows are not content and are skipped; every other window counts, whatever
/// its layer, so a menu bar, the Dock, a notification or another app's panel in front of the point makes
/// it `Covered`. The coordinates are untrusted model output: this is the check that a click cannot land
/// on a window of another app.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn hit_test(stack: &[StackWin], target: i32, x: f64, y: f64) -> Hit {
    for w in stack {
        if w.layer >= CURSOR_LEVEL || w.alpha <= 0.0 || !w.rect.has_area() || !w.rect.contains(x, y) { continue; }
        return if w.pid == target { Hit::Ours } else { Hit::Covered(w.pid) };
    }
    Hit::Nobody
}

/// Whether a kind of pointer action is only safe to send with its app in front.
///
/// Every kind says yes today. That is the conservative choice, because none of this could be tried live
/// when it was written:
/// - hover: AppKit tracking areas are made `activeInKeyWindow` or `activeInActiveApp` by almost every
///   control, so a hover over a background app shows nothing; there is nothing to send.
/// - click, double, triple, right click and drag: the first click on an inactive app's window is normally
///   an activation click and is not passed to the control, and whether an event posted straight to the
///   process is treated differently is not known.
/// - scroll: a real wheel does scroll the window under the pointer even when its app is in the
///   background, but whether a wheel event posted to a process does is not known.
///
/// To allow a kind in the background later, change this table after checking it live; the tests pin it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn pointer_needs_front(p: &Pointer) -> bool {
    match p {
        Pointer::Hover { .. } | Pointer::Click { .. } | Pointer::Drag { .. } | Pointer::Scroll { .. } => true,
    }
}

/// Whether the points may be sent to: the app must be in front when its kind needs that
/// (`foreground_required`, also when the front cannot be read), no point may be where no window is
/// (`invalid_input`: the coordinates are wrong), and none may be under another app's window
/// (`foreground_required`: bringing the app forward is the remedy, and we do not do it).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn pointer_gate(needs_front: bool, front: Option<i32>, target: i32, hits: &[Hit]) -> Result<(), ErrorCode> {
    if needs_front && front != Some(target) { return Err(ErrorCode::ForegroundRequired); }
    for h in hits {
        match h {
            Hit::Ours => {}
            Hit::Nobody => return Err(ErrorCode::InvalidInput),
            Hit::Covered(_) => return Err(ErrorCode::ForegroundRequired),
        }
    }
    Ok(())
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MouseKind { Move, Down, Up, Drag }

/// One synthetic mouse event.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq)]
struct MouseStep { kind: MouseKind, button: Button, x: f64, y: f64, click_state: i64 }

/// The CGEventType number: left down 1, left up 2, right down 3, right up 4, moved 5, left dragged 6,
/// right dragged 7.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn mouse_type(kind: MouseKind, button: Button) -> u32 {
    match (kind, button) {
        (MouseKind::Move, _) => 5,
        (MouseKind::Down, Button::Left) => 1,
        (MouseKind::Up, Button::Left) => 2,
        (MouseKind::Down, Button::Right) => 3,
        (MouseKind::Up, Button::Right) => 4,
        (MouseKind::Drag, Button::Left) => 6,
        (MouseKind::Drag, Button::Right) => 7,
    }
}

/// CGMouseButton: left 0, right 1.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn cg_button(b: Button) -> u32 { match b { Button::Left => 0, Button::Right => 1 } }

/// The pointer arrives, then `count` press-and-release pairs, each carrying its click number (that number
/// is what makes the second pair a double click).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn click_plan(x: f64, y: f64, button: Button, count: u8) -> Vec<MouseStep> {
    let step = |kind, click_state| MouseStep { kind, button, x, y, click_state };
    let mut v = vec![step(MouseKind::Move, 0)];
    for n in 1..=i64::from(count) {
        v.push(step(MouseKind::Down, n));
        v.push(step(MouseKind::Up, n));
    }
    v
}

/// Points along a straight drag: enough that the app sees movement (one per 15 points, 4 to 40), the last
/// exactly at the end.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn drag_path(from: (f64, f64), to: (f64, f64)) -> Vec<(f64, f64)> {
    let dist = ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt();
    let n = ((dist / 15.0).ceil() as usize).clamp(4, 40);
    (1..=n).map(|i| {
        if i == n { to } else { let t = i as f64 / n as f64; (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t) }
    }).collect()
}

/// Arrive at the start, press, move in steps with the button held, release at the end.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn drag_plan(from: (f64, f64), to: (f64, f64)) -> Vec<MouseStep> {
    let s = |kind, (x, y): (f64, f64), click_state| MouseStep { kind, button: Button::Left, x, y, click_state };
    let mut v = vec![s(MouseKind::Move, from, 0), s(MouseKind::Down, from, 1)];
    v.extend(drag_path(from, to).into_iter().map(|p| s(MouseKind::Drag, p, 1)));
    v.push(s(MouseKind::Up, to, 1));
    v
}

/// The most a single wheel event carries, so a long scroll is a run of small steps (an app may coalesce
/// or ignore one huge event).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const WHEEL_CHUNK_LINES: i32 = 5;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const WHEEL_CHUNK_PIXELS: i32 = 100;

/// The wheel events for a scroll: the CG unit (0 pixels, 1 lines) and (vertical, horizontal) values per
/// event, in the CG sign convention. Our `dy` is positive when scrolling down and CG's vertical wheel is
/// positive when scrolling up, so it is negated; the horizontal wheel is negated by the same reasoning
/// (positive scrolls the content toward the right, i.e. the view to the left). The sum of the events is
/// exactly the amount asked for. The signs follow Apple's documentation and have not been checked live.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn wheel_plan(dx: i32, dy: i32, unit: ScrollUnit) -> (u32, Vec<(i32, i32)>) {
    let (units, chunk) = match unit { ScrollUnit::Pixels => (0, WHEEL_CHUNK_PIXELS), ScrollUnit::Lines => (1, WHEEL_CHUNK_LINES) };
    let big = i64::from(dx.unsigned_abs().max(dy.unsigned_abs()));
    let n = ((big + i64::from(chunk) - 1) / i64::from(chunk)).max(1);
    let upto = |d: i32, i: i64| i64::from(d) * i / n;
    let events = (1..=n).map(|i| {
        let (sx, sy) = (upto(dx, i) - upto(dx, i - 1), upto(dy, i) - upto(dy, i - 1));
        (-(sy as i32), -(sx as i32))
    }).collect();
    (units, events)
}

/// Where in the window list each on-screen window is, front to back.
#[cfg(target_os = "macos")]
fn window_stack() -> Vec<StackWin> { cgwin::stack() }

/// The centre of the element, or a point as given; the element that was read, for a read-back.
#[cfg(target_os = "macos")]
fn spot_point(app: &str, s: &Spot) -> Result<((f64, f64), Option<core_foundation::base::CFType>), ErrorCode> {
    match s {
        Spot::Point { x, y } => Ok(((f64::from(*x), f64::from(*y)), None)),
        // the engine turns an anchor into a point from the element's bounds when it acts; one that gets this far was not
        Spot::Anchor(_) => Err(ErrorCode::InvalidInput),
        Spot::Element(ElementId(id)) => {
            let el = resolve(app, &parse_path(id).ok_or(ErrorCode::InvalidInput)?)?;
            let f = ax::facts(&el).frame.filter(Rect::has_area).ok_or(ErrorCode::Unsupported)?; // no geometry: nothing to aim at
            Ok(((f.x + f.w / 2.0, f.y + f.h / 2.0), Some(el)))
        }
    }
}

/// The scroll position of the scroll area under a point: its vertical and horizontal scroll bar values,
/// for reading a scroll back. `None` when there is no scroll area there or it shows no bars.
#[cfg(target_os = "macos")]
fn scroll_position(root: &core_foundation::base::CFType, x: f64, y: f64) -> Option<(Option<f64>, Option<f64>)> {
    use core_foundation::number::CFNumber;
    let mut el = ax::element_at(root, x, y)?;
    for _ in 0..20 {
        if ax::string_attr(&el, "AXRole").as_deref() == Some("AXScrollArea") {
            let bar = |name: &str| ax::attr(&el, name).and_then(|b| ax::attr(&b, "AXValue")).and_then(|v| v.downcast_into::<CFNumber>()).and_then(|n| n.to_f64());
            let pos = (bar("AXVerticalScrollBar"), bar("AXHorizontalScrollBar"));
            return (pos.0.is_some() || pos.1.is_some()).then_some(pos);
        }
        el = ax::attr(&el, "AXParent")?;
    }
    None
}

#[cfg(target_os = "macos")]
fn post_plan(pid: i32, plan: &[MouseStep], gap_ms: u64) -> Result<(), ErrorCode> {
    for (i, s) in plan.iter().enumerate() {
        if i > 0 { std::thread::sleep(std::time::Duration::from_millis(gap_ms)); }
        if !ax::post_mouse(pid, mouse_type(s.kind, s.button), cg_button(s.button), s.x, s.y, s.click_state) { return Err(ErrorCode::Unavailable); }
    }
    Ok(())
}

/// The order every pointer action keeps: wait for the person to be idle, then (only then) check that the
/// front app and the windows under the points allow it, then send. A refusal at any stage sends nothing
/// and the later stages are not run. What the gate hands over is what is sent, so nothing read before the
/// wait (which can be seconds) is trusted after it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn yield_then_gate_then_send<R, T>(
    wait_for_idle: impl FnOnce() -> Result<(), ErrorCode>,
    gate: impl FnOnce() -> Result<R, ErrorCode>,
    send: impl FnOnce(R) -> Result<T, ErrorCode>,
) -> Result<T, ErrorCode> {
    wait_for_idle()?;
    let checked = gate()?;
    send(checked)
}

/// Click, hover, drag or scroll with synthetic mouse events posted to the app's process. The arguments
/// and elements are resolved first (a bad id fails at once), then `yield_then_gate_then_send`. Nothing is
/// sent unless the app is in front (see `pointer_needs_front`) and every point is in a window of that app
/// and not under another's.
#[cfg(target_os = "macos")]
fn pointer_action(app: &str, p: &Pointer) -> Result<Outcome, ErrorCode> {
    if !ax::trusted() { return Err(ErrorCode::PermissionDenied); }
    let pid = running_pid(app).ok_or(ErrorCode::NotFound)?;
    for s in p.spots() { spot_point(app, s)?; }
    yield_then_gate_then_send(
        yield_to_human,
        || {
            let resolved = p.spots().into_iter().map(|s| spot_point(app, s)).collect::<Result<Vec<_>, _>>()?;
            let stack = window_stack();
            if stack.is_empty() { return Err(ErrorCode::Unavailable); }
            let hits: Vec<Hit> = resolved.iter().map(|((x, y), _)| hit_test(&stack, pid, *x, *y)).collect();
            pointer_gate(pointer_needs_front(p), ax::front_pid(), pid, &hits)?;
            Ok(resolved)
        },
        |resolved| send_pointer(pid, p, &resolved),
    )
}

#[cfg(target_os = "macos")]
fn send_pointer(pid: i32, p: &Pointer, resolved: &[((f64, f64), Option<core_foundation::base::CFType>)]) -> Result<Outcome, ErrorCode> {
    let pause = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
    match p {
        Pointer::Click { button, count, .. } => {
            let ((x, y), el) = &resolved[0];
            // a toggle has a value to read back: wait briefly for it to change, as `press` does
            let toggle = el.as_ref().map(|e| (e, ax::facts(e))).filter(|(_, f)| TOGGLES.contains(&f.role.as_str()) && *count == 1 && *button == Button::Left);
            post_plan(pid, &click_plan(*x, *y, *button, *count), 15)?;
            let what = match (button, count) { (Button::Right, _) => "right-clicked", (_, 1) => "clicked", (_, 2) => "double-clicked", _ => "triple-clicked" };
            if let Some((e, before)) = toggle {
                let was = value_text(&before.role, None, before.value);
                for _ in 0..4 {
                    pause(40);
                    let now = value_text(&before.role, None, ax::facts(e).value);
                    if now != was {
                        let (w, n) = (was.clone().unwrap_or_default(), now.unwrap_or_default());
                        return Ok(Outcome::new(format!("{what} ({x:.0}, {y:.0}); value {w:?} -> {n:?}; verified"), true).with_diff(w, n).with_delivery("event"));
                    }
                }
                return Ok(Outcome::new(format!("{what} ({x:.0}, {y:.0}); the toggle's value did not change (the app may have ignored the event)"), false).with_delivery("event"));
            }
            Ok(Outcome::new(format!("{what} ({x:.0}, {y:.0}); effect not read back"), false).with_delivery("event"))
        }
        Pointer::Hover { .. } => {
            let ((x, y), _) = &resolved[0];
            post_plan(pid, &[MouseStep { kind: MouseKind::Move, button: Button::Left, x: *x, y: *y, click_state: 0 }], 0)?;
            Ok(Outcome::new(format!("moved the app's pointer to ({x:.0}, {y:.0}); effect not read back (the real cursor was not moved)"), false).with_delivery("event"))
        }
        Pointer::Drag { .. } => {
            let (from, to) = (resolved[0].0, resolved[1].0);
            post_plan(pid, &drag_plan(from, to), 8)?;
            Ok(Outcome::new(format!("dragged from ({:.0}, {:.0}) to ({:.0}, {:.0}); effect not read back", from.0, from.1, to.0, to.1), false).with_delivery("event"))
        }
        Pointer::Scroll { dx, dy, unit, .. } => {
            let ((x, y), _) = &resolved[0];
            let root = ax::app_root(pid);
            let before = root.as_ref().and_then(|r| scroll_position(r, *x, *y));
            let (units, events) = wheel_plan(*dx, *dy, *unit);
            for (i, (w1, w2)) in events.iter().enumerate() {
                if i > 0 { pause(10); }
                if !ax::post_scroll(pid, units, *w1, *w2, *x, *y) { return Err(ErrorCode::Unavailable); }
            }
            let amount = format!("by dx {dx} dy {dy} {}", if *unit == ScrollUnit::Lines { "lines" } else { "pixels" });
            // scrolling animates: look a few times before saying it did not move
            let mut after = None;
            for _ in 0..5 {
                pause(60);
                after = root.as_ref().and_then(|r| scroll_position(r, *x, *y));
                if after != before { break; }
            }
            Ok(match (before, after) {
                (Some(b), Some(a)) if a != b => {
                    let show = |p: (Option<f64>, Option<f64>)| format!("vertical {:?} horizontal {:?}", p.0, p.1);
                    Outcome::new(format!("scrolled at ({x:.0}, {y:.0}) {amount}; the scroll position moved; verified"), true).with_diff(show(b), show(a)).with_delivery("event")
                }
                (Some(_), Some(_)) => Outcome::new(format!("scrolled at ({x:.0}, {y:.0}) {amount}; the scroll position did not change (at its end, or the app ignored the event)"), false).with_delivery("event"),
                _ => Outcome::new(format!("scrolled at ({x:.0}, {y:.0}) {amount}; no scroll bar found there to read back"), false).with_delivery("event"),
            })
        }
    }
}

/// Points one line of a scroll moves the content: a mouse wheel's own step is of this order, and the answer says it.
#[cfg(target_os = "macos")]
const SCROLL_POINTS_PER_LINE: f64 = 40.0;
/// When the size of what is scrolled cannot be read: the part of the whole one line moves.
#[cfg(target_os = "macos")]
const SCROLL_FRACTION_PER_LINE: f64 = 0.04;

/// Scroll the nearest scroll area at or above `el` through its own scroll bars (their `AXValue`, 0 at the top or left, 1 at the end):
/// no pointer and no event, so the app need not be in front. Read back from the bars. An area with no bar on the asked axis is
/// `Unsupported` (web content and some custom views have none): the caller may then use the pointer, which needs the app in front.
#[cfg(target_os = "macos")]
fn scroll_by_bars(el: &core_foundation::base::CFType, id: &str, dy: i32, dx: i32) -> Result<Outcome, ErrorCode> {
    let mut cur = el.clone();
    let mut area = None;
    for _ in 0..12 {
        if ax::string_attr(&cur, "AXRole").as_deref() == Some("AXScrollArea") { area = Some(cur.clone()); break; }
        match ax::attr(&cur, "AXParent") { Some(p) => cur = p, None => break }
    }
    let area = area.ok_or(ErrorCode::Unsupported)?;
    let viewport = ax::facts(&area).frame;
    let content = ax::attr(&area, "AXContents").and_then(|v| v.downcast_into::<core_foundation::array::CFArray>())
        .and_then(|a| {
            use core_foundation::base::TCFType;
            if a.is_empty() { None } else { a.get(0).map(|p| unsafe { core_foundation::base::CFType::wrap_under_get_rule(*p) }) }
        })
        .and_then(|c| ax::facts(&c).frame);
    let mut said = vec![];
    let mut moved_any = false;
    let mut asked = 0;
    for (lines, bar_attr, vertical) in [(dy, "AXVerticalScrollBar", true), (dx, "AXHorizontalScrollBar", false)] {
        if lines == 0 { continue; }
        let bar = ax::attr(&area, bar_attr).ok_or(ErrorCode::Unsupported)?;
        let was = ax::f64_attr(&bar, "AXValue").ok_or(ErrorCode::Unsupported)?;
        asked += 1;
        // how much of the whole one line is: the points of a line over the points that can scroll
        let fraction = match (viewport, content) {
            (Some(v), Some(c)) => {
                let room = if vertical { c.h - v.h } else { c.w - v.w };
                if room > 1.0 { SCROLL_POINTS_PER_LINE / room } else { 0.0 }
            }
            _ => SCROLL_FRACTION_PER_LINE,
        };
        let name = match (vertical, lines > 0) { (true, true) => "down", (true, false) => "up", (false, true) => "right", (false, false) => "left" };
        if fraction == 0.0 { said.push(format!("nothing to scroll {name}: everything fits")); continue; }
        let target = (was + f64::from(lines) * fraction).clamp(0.0, 1.0);
        if (target - was).abs() < 1e-6 { said.push(format!("already at the {} end", if vertical { if lines > 0 { "bottom" } else { "top" } } else if lines > 0 { "right" } else { "left" })); continue; }
        if !ax::set_f64(&bar, "AXValue", target) { return Err(ErrorCode::Unsupported); }
        std::thread::sleep(std::time::Duration::from_millis(80)); // scrolling animates
        let now = ax::f64_attr(&bar, "AXValue").unwrap_or(was);
        if (now - was).abs() > 1e-4 { moved_any = true; said.push(format!("{name} {} line{}: {was:.2} -> {now:.2}", lines.abs(), if lines.abs() == 1 { "" } else { "s" })); }
        else { said.push(format!("{name}: the bar stayed at {was:.2} (the app ignored the move)")); }
    }
    if asked == 0 { return Err(ErrorCode::Unsupported); }
    Ok(Outcome::new(format!("scrolled the area of {id} through its scroll bars ({}); no pointer or event was used, so the app can stay in the background{}", said.join("; "), if moved_any { "; verified" } else { "" }), moved_any).with_delivery("ax"))
}

/// The AX-only verbs of `Action::Perform`. Each says plainly what it could and could not read back.
#[cfg(target_os = "macos")]
fn perform_verb(el: &core_foundation::base::CFType, id: &str, verb: &Verb) -> Result<Outcome, ErrorCode> {
    let before = ax::facts(el);
    match verb {
        Verb::ScrollToVisible => {
            if !ax::perform(el, "AXScrollToVisible") { return Err(ErrorCode::Unsupported); }
            std::thread::sleep(std::time::Duration::from_millis(60)); // scrolling animates
            let after = ax::facts(el);
            let moved = after.frame != before.frame;
            Ok(Outcome::new(
                if moved { format!("scrolled {id} into view; its position changed; verified") }
                else { format!("asked {id} to scroll into view; its position did not change (already visible, or not scrollable)") },
                moved))
        }
        Verb::Focus => {
            if !ax::set_bool(el, "AXFocused", true) { return Err(ErrorCode::Unsupported); }
            if ax::bool_attr(el, "AXFocused") == Some(true) {
                Ok(Outcome::new(format!("focused {id}; verified"), true))
            } else {
                Err(ErrorCode::VerifyFailed)
            }
        }
        Verb::ShowMenu => {
            if !ax::perform(el, "AXShowMenu") { return Err(ErrorCode::Unsupported); }
            Ok(Outcome::new(format!("asked {id} to show its menu; read the app to see it"), false))
        }
        Verb::Increment | Verb::Decrement => {
            let (name, word) = if *verb == Verb::Increment { ("AXIncrement", "incremented") } else { ("AXDecrement", "decremented") };
            let was = value_text(&before.role, None, before.value);
            if !ax::perform(el, name) { return Err(ErrorCode::Unsupported); }
            for _ in 0..4 {
                std::thread::sleep(std::time::Duration::from_millis(40));
                let now = value_text(&before.role, None, ax::facts(el).value);
                if now != was {
                    let (w, n) = (was.clone().unwrap_or_default(), now.unwrap_or_default());
                    return Ok(Outcome::new(format!("{word} {id}; value {w:?} -> {n:?}; verified"), true).with_diff(w, n));
                }
            }
            Ok(Outcome::new(format!("{word} {id}; the value did not change (at its limit?)"), false))
        }
        Verb::Scroll { dy, dx } => scroll_by_bars(el, id, *dy, *dx),
        Verb::Select { start, len } => {
            if is_secure(&before.role, before.subrole.as_deref()) { return Err(ErrorCode::Unsupported); }
            let text = ax::string_attr(el, "AXValue").ok_or(ErrorCode::Unsupported)?;
            let (loc, units, picked) = utf16_range(&text, *start, *len).ok_or(ErrorCode::InvalidInput)?;
            if !ax::select_range(el, loc, units) { return Err(ErrorCode::Unsupported); }
            if *len == 0 {
                return Ok(Outcome::new(format!("put the caret at character {start} of {id}; not read back"), false));
            }
            if ax::string_attr(el, "AXSelectedText").as_deref() == Some(picked.as_str()) {
                Ok(Outcome::new(format!("selected characters {start}..{} of {id}; verified", start + len), true).with_diff("", snippet(&picked, 200)))
            } else {
                Err(ErrorCode::VerifyFailed)
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn act_ax(app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
    match action {
        Action::Click(ElementId(id)) => {
            let el = resolve(app, &parse_path(id).ok_or(ErrorCode::InvalidInput)?)?;
            let before = ax::facts(&el);
            let toggle = TOGGLES.contains(&before.role.as_str());
            if !ax::press(&el) { return Err(ErrorCode::Unsupported); }
            if toggle {
                // a checkbox or radio button has a value we can read back: wait briefly for it to change
                let was = value_text(&before.role, None, before.value);
                for _ in 0..4 {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                    let now = value_text(&before.role, None, ax::facts(&el).value);
                    if now != was {
                        let (w, n) = (was.clone().unwrap_or_default(), now.unwrap_or_default());
                        return Ok(Outcome::new(format!("pressed {id}; value {w:?} -> {n:?}; verified"), true).with_diff(w, n));
                    }
                }
            }
            // AXPress reports acceptance only; for other roles there is no generic read-back of its effect.
            Ok(Outcome::new(format!("pressed {id}; effect not read back"), false))
        }
        Action::SetValue(ElementId(id), text) => {
            let el = resolve(app, &parse_path(id).ok_or(ErrorCode::InvalidInput)?)?;
            let f = ax::facts(&el);
            if is_secure(&f.role, f.subrole.as_deref()) {
                return Err(ErrorCode::Unsupported); // passwords are for the human, not the model
            }
            let old = ax::string_attr(&el, "AXValue").unwrap_or_default();
            if !ax::set_string(&el, "AXValue", text) { return Err(ErrorCode::Unsupported); }
            match ax::string_attr(&el, "AXValue") {
                Some(v) if v == *text => Ok(Outcome::new(format!("set {id}; verified"), true)
                    .with_diff(snippet(&old, 200), snippet(&v, 200))
                    .with_undo(UndoRecord::new(id.clone(), f.role.clone(), pick_label(f.title.clone(), f.description.clone()), old.clone(), v.clone()))),
                _ => Err(ErrorCode::VerifyFailed),
            }
        }
        Action::Launch { activate } => launch_app(app, *activate),
        Action::Activate => activate_app(app),
        Action::Quit => quit_app(app, &[]), // zoom and quit_app: through `Platform::quit` the engine hands over the session's chain
        Action::Menu { path } => choose_menu(app, path),
        Action::Undo => Err(ErrorCode::Unsupported), // the engine turns an undo into a write before it reaches here
        Action::TypeText(text) => type_at_caret(app, text),
        // ---- r4.5 secrets: the engine calls `type_secret`, which has the value. This arm fails closed.
        Action::TypeSecret { .. } => Err(ErrorCode::Unsupported),
        // ---- end r4.5 secrets ----
        Action::Key(spec) => press_chord(app, spec),
        Action::Pointer(p) => pointer_action(app, p),
        Action::Window { id, title, op } => windows::act(app, id, title.as_deref(), op), // wave3/windows
        Action::Perform(ElementId(id), verb) => {
            let el = resolve(app, &parse_path(id).ok_or(ErrorCode::InvalidInput)?)?;
            perform_verb(&el, id, verb)
        }
        Action::AppendText(ElementId(id), text) => {
            let el = resolve(app, &parse_path(id).ok_or(ErrorCode::InvalidInput)?)?;
            let f = ax::facts(&el);
            if is_secure(&f.role, f.subrole.as_deref()) {
                return Err(ErrorCode::Unsupported); // passwords are for the human, not the model
            }
            let old = ax::string_attr(&el, "AXValue").unwrap_or_default();
            let want = format!("{old}{text}");
            // Insert at the end through the selection, which keeps rich text, undo and the caret
            // intact and does not rewrite the whole document. Some controls ignore that: then, and
            // only then (value unchanged), fall back to replacing the whole value.
            let inserted = ax::select_end(&el, old.encode_utf16().count() as isize)
                && ax::set_string(&el, "AXSelectedText", text)
                && ax::string_attr(&el, "AXValue").as_deref() != Some(old.as_str());
            if !inserted && !ax::set_string(&el, "AXValue", &want) { return Err(ErrorCode::Unsupported); }
            match ax::string_attr(&el, "AXValue") {
                Some(v) if v == want => Ok(Outcome::new(format!("appended to {id}; verified"), true)
                    .with_diff(snippet(&old, 200), snippet(&v, 200))
                    .with_undo(UndoRecord::new(id.clone(), f.role.clone(), pick_label(f.title.clone(), f.description.clone()), old.clone(), v.clone()))),
                _ => Err(ErrorCode::VerifyFailed),
            }
        }
    }
}

/// The `doctor` lines for the macOS backend, from what was observed. Separate from the system calls so the
/// text (what a person is told to do) is tested on every OS.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // only the macOS impl calls it; the tests run everywhere
fn doctor_checks(ax_ok: bool, sr_ok: bool, front: Option<&str>, lookup: bool) -> Vec<Check> {
    let shortcut = |name: &str| format!("shortcut: `deskhand doctor --fix`, or `open \"{}\"`", deskhand_core::settings_url(name).unwrap_or_default());
    vec![
        Check::new("accessibility", ax_ok,
            if ax_ok { "granted".to_string() } else {
                "not granted: System Settings > Privacy & Security > Accessibility, add the app running deskhand".to_string()
            })
            .with_fix(format!("open System Settings > Privacy & Security > Accessibility, click +, add the app that runs deskhand (your terminal, or the MCP client that launched it) and switch it on, then restart that app; {}", shortcut("accessibility"))),
        Check::new("screen recording", sr_ok,
            if sr_ok { "granted".to_string() } else {
                "not granted (needed for screenshot, zoom and ocr only; everything else works without it): System Settings > Privacy & Security > Screen Recording".to_string()
            })
            .with_fix(format!("open System Settings > Privacy & Security > Screen Recording and switch on the app that runs deskhand, then restart that app; {}", shortcut("screen recording"))),
        Check::new("focus detection", front.is_some(),
            match front {
                Some(name) => format!("frontmost app is {name:?}"),
                None => "could not read the frontmost app; focus-steal counts would be blind".to_string(),
            })
            .with_fix("grant Accessibility first (see the accessibility check), then run `deskhand doctor` again; if it still fails, log out and back in"),
        Check::new("process lookup", lookup,
            if lookup { "ok".to_string() } else { "could not find a Finder process".to_string() })
            .with_fix("Finder is not running: open it with `open -a Finder` and run `deskhand doctor` again"),
    ]
}

#[cfg(target_os = "macos")]
impl Platform for MacPlatform {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.tree_view(app, true) }

    /// An app with an empty accessibility tree is read from its window's pixels (wave4/ocr).
    fn pixel_provider(&self) -> Option<Box<dyn deskhand_core::PixelProvider>> { Some(Box::new(ocr::MacOcr)) }

    /// With `menus` false a menu is not read at all (its children are only counted), which is most of
    /// a typical app's nodes and most of the time a read takes.
    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        /// `None` when the element is scrolled out of view (only judged in the compact view): the caller counts it.
        fn walk(el: &core_foundation::base::CFType, id: String, depth: usize, budget: &mut usize, menus: bool, clip: Option<Rect>) -> Option<Node> {
            let f = ax::facts(el);
            // the windows themselves are never skipped; below them, what is outside the visible area is
            if !menus && depth > 1 && off_screen(f.frame, clip) { return None; }
            *budget = budget.saturating_sub(1);
            let child_clip = if menus { None } else { clip_for_children(depth, &f.role, f.frame, clip) };
            let mut node = Node::new(id.clone(), f.role.clone());
            node.bounds = f.frame.map(|r| Bounds::new(r.x.round() as i32, r.y.round() as i32, r.w.round() as i32, r.h.round() as i32));
            node.title = pick_label(f.title, f.description);
            node.value = value_text(&f.role, f.subrole.as_deref(), f.value);
            node.selected = f.selected;
            let skip = (!menus && f.role == "AXMenu") || depth >= MAX_DEPTH;
            if skip {
                node.collapsed = f.children.len(); // at least this many: what is below them was not read
            } else {
                // A long list: ask which rows are on screen and read only those (plus the header), instead of
                // reading every row and then discarding the ones outside the window. This is what keeps a
                // read of a 5,000-file folder as cheap as one of 100.
                let only = if !menus && ROW_LISTS.contains(&f.role.as_str()) && f.children.len() > 20 {
                    ax::visible_row_indexes(el, &f.children).and_then(|(rows, header)| visible_children(f.children.len(), &rows, header))
                } else { None };
                let wanted: Vec<usize> = match &only {
                    Some((keep, hidden)) => {
                        node.collapsed += hidden;
                        if *hidden > 0 { node.note = Some(deskhand_core::VISIBLE_ROWS_NOTE.into()); }
                        keep.clone()
                    }
                    None => (0..f.children.len()).collect(),
                };
                for (n, &i) in wanted.iter().enumerate() {
                    if *budget == 0 {
                        node.collapsed += wanted.len() - n; // siblings cut by the node budget
                        break;
                    }
                    match walk(&f.children[i], child_id(&id, i), depth + 1, budget, menus, child_clip) {
                        Some(n) => node.children.push(n),
                        None => node.collapsed += 1, // scrolled out of view
                    }
                }
            }
            Some(node)
        }
        ax::count_tree_calls(|| {
            let root = resolve(app, &[])?;
            if let Some(pid) = pid_of(app) {
                if enable_web_accessibility(pid, &root) { std::thread::sleep(std::time::Duration::from_millis(400)); } // the page builds its tree after being asked
            }
            let mut budget = MAX_NODES;
            walk(&root, String::new(), 0, &mut budget, menus, None).ok_or(ErrorCode::NotFound)
        })
    }

    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        // every action here goes through the accessibility API: no pointer, no key events
        act_ax(app, action).map(|o| if o.delivery.is_some() { o } else { o.with_delivery("ax") })
    }

    // ---- r4.5 secrets ----
    fn type_secret(&self, app: &str, secret: &deskhand_core::Secret) -> Result<Outcome, ErrorCode> {
        type_secret_at_caret(app, secret)
    }
    // ---- end r4.5 secrets ----

    fn subscribe(&self, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> {
        if !ax::trusted() { return Err(ErrorCode::PermissionDenied); }
        let pid = pid_of(app).ok_or(ErrorCode::NotFound)?;
        let children = std::sync::Mutex::new(deskhand_core::enumcache::EnumCache::new(EVENT_CACHE_TTL, std::sync::Arc::clone(event_cache_counters())));
        let ctx = Box::into_raw(Box::new(ObserverCtx { app: app.to_string(), sink, children })) as usize;
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || observer_thread(pid, ctx, tx));
        let free = move || drop(unsafe { Box::from_raw(ctx as *mut ObserverCtx) });
        match rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(Ok(stop)) => Ok(Subscription::new(move || {
                stop.0.stop();
                let _ = thread.join(); // after this no callback can run, so freeing ctx is safe
                free();
            })),
            Ok(Err(e)) => { let _ = thread.join(); free(); Err(e) }
            Err(_) => {
                note_unavailable(app, format!("accessibility observer for {app} did not respond in time. Check if {app} is hung and run deskhand doctor."));
                Err(ErrorCode::Unavailable) // thread never reported; leak ctx rather than risk a use-after-free
            }
        }
    }

    fn apps(&self) -> Result<Vec<String>, ErrorCode> {
        let o = std::process::Command::new("lsappinfo").arg("list").output().map_err(|_| {
            note_unavailable("", "lsappinfo failed to list running apps. Check that a desktop session is active and run deskhand doctor.");
            ErrorCode::Unavailable
        })?;
        if !o.status.success() {
            note_unavailable("", "lsappinfo failed to list running apps. Check that a desktop session is active and run deskhand doctor.");
            return Err(ErrorCode::Unavailable);
        }
        Ok(list_apps(&String::from_utf8_lossy(&o.stdout), |n| !matches!(find_exact(n), Found::No)))
    }

    fn app_infos(&self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> {
        let o = std::process::Command::new("lsappinfo").arg("list").output().map_err(|_| {
            note_unavailable("", "lsappinfo failed to list running apps. Check that a desktop session is active and run deskhand doctor.");
            ErrorCode::Unavailable
        })?;
        if !o.status.success() {
            note_unavailable("", "lsappinfo failed to list running apps. Check that a desktop session is active and run deskhand doctor.");
            return Err(ErrorCode::Unavailable);
        }
        let windows = cgwin::all_windows();
        // who is in front: Launch Services' answer, read only (it activates nothing)
        let front = ax::front_pid().or_else(|| frontmost_via_lsappinfo().as_deref().and_then(pid_from_identity));
        let pids_named = |n: &str| all_pids().into_iter().filter(|&p| exe_name(p).as_deref() == Some(n)).collect::<Vec<_>>();
        Ok(app_infos_from(&String::from_utf8_lossy(&o.stdout), pids_named, exe_path, windows.as_deref(), front))
    }

    fn quit_refusal(&self, app: &str, host_pids: &[u32]) -> Option<String> { quit_refusal_of(app, host_pids) }
    fn quit(&self, app: &str, host_pids: &[u32]) -> Result<Outcome, ErrorCode> {
        quit_app(app, host_pids).map(|o| if o.delivery.is_some() { o } else { o.with_delivery("os") })
    }

    fn frontmost(&self) -> Option<String> { frontmost_app() }

    // ---- r5.5: reads without the hub lock; the event-id caches' counters
    fn live_source(&self) -> Option<std::sync::Arc<dyn deskhand_core::LiveSource>> { Some(std::sync::Arc::new(MacLive)) }
    fn cache_stats(&self) -> deskhand_core::CacheStats { event_cache_counters().stats() }
    // ---- end r5.5
    fn platform_calls(&self) -> Option<u64> { Some(ax_call_counter().count()) }

    // --- the foreground rule: the same idle time the focus watch reads, and the same hand-back it does
    fn user_idle_secs(&self) -> Option<f64> { ax::user_idle_secs() }
    fn hand_front_back(&self, identity: &str) -> bool { bring_to_front(identity) }

    // --- app fingerprints: the shipped table was measured on this platform
    fn shipped_app_hints(&self) -> bool { true }

    // the same test the accessibility opt-in uses, answered without switching anything on
    fn is_electron(&self, app: &str) -> bool {
        pid_of(app).and_then(exe_path).and_then(|e| electron_framework_path(&e)).is_some_and(|f| std::path::Path::new(&f).is_dir())
    }

    fn foreground(&self, app: &str, action: &Action) -> Foreground {
        match action {
            Action::Key(spec) if deskhand_core::parse_chord(spec).is_some_and(|c| needs_front(c.mods)) => match (pid_of(app), ax::front_pid()) {
                (Some(p), Some(f)) => if p == f { Foreground::InFront } else { Foreground::NotInFront },
                _ => Foreground::Unknown,
            },
            Action::Pointer(_) => match (pid_of(app), ax::front_pid()) {
                (Some(p), Some(f)) => if p == f { Foreground::InFront } else { Foreground::NotInFront },
                _ => Foreground::Unknown,
            },
            _ => Foreground::NotNeeded,
        }
    }

    fn focus_begin(&self, app: &str, seq: u64, before: Option<&str>) {
        let m = focus_monitor::get();
        m.lock().begin(seq, app, before, std::time::Instant::now());
        m.wake();
    }

    fn focus_end(&self) {
        if let Some(m) = focus_monitor::existing() { m.lock().end(std::time::Instant::now()); }
    }

    /// Each action has a window of its own, so an action that returns closes its own and not that of another one still in the app.
    fn focus_end_for(&self, seq: u64) {
        if let Some(m) = focus_monitor::existing() { m.lock().end_seq(seq, std::time::Instant::now()); }
    }

    fn focus_events(&self) -> Vec<FocusEvent> {
        focus_monitor::existing().map(|m| m.lock().take_events()).unwrap_or_default()
    }

    fn set_focus_restore(&self, on: bool) { focus_monitor::get().lock().set_restore(on); }

    fn take_user_stop(&self) -> bool { stop_monitor::take() }

    /// The names on the app's bundle, so a rule written with the name a person uses also covers the
    /// process (a deny on `Microsoft Teams` must stop `MSTeams`).
    fn aliases(&self, app: &str) -> Vec<String> {
        // resolved the way launch and activate resolve a name, so the policy sees the same process they act on; a name that fits
        // several instances is judged by what they all go by (a deny of the app holds whichever of them a call would reach)
        let mut out: Vec<String> = vec![];
        for pid in policy_pids(app) {
            let Some(path) = exe_path(pid) else { continue };
            // the process name first, then the bundle names outermost first: the last is the app's own, which is
            // what an allow-list is compared with
            for n in exe_name(pid).into_iter().chain(bundle_names(&path)).filter(|n| n != app) {
                if !out.contains(&n) { out.push(n); }
            }
        }
        out
    }

    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        match req {
            Capability::Screenshot { app, max_side } => screenshot_window(app, *max_side).map(CapResult::Image),
            Capability::Zoom { app, x, y, w, h, max_side } => zoom_window(app, &deskhand_core::ZoomRect::new(*x, *y, *w, *h), *max_side).map(CapResult::Image),
            Capability::MenuList { app, path } => menu_list(app, path),
            Capability::Windows { app } => windows::list(app).map(|windows| CapResult::Windows { windows }), // wave3/windows
            Capability::OpenResource { resource, app, activate } => open_resource(resource, app.as_deref(), *activate),
            Capability::ListDisplays => displays::list().map(|text| CapResult::Text { text }),
            Capability::FilePickerState { app, window } => picker::state(app, *window).map(|text| CapResult::Text { text }),
            Capability::FilePickerChoose { app, picker_id, path, timeout_ms } => picker::choose(app, picker_id, path.as_deref(), std::time::Duration::from_millis(*timeout_ms))
                .map(|summary| CapResult::Done { summary, verified: false }),
            _ => clipboard_capability(req),
        }
    }

    fn default_opener(&self, argument: &str) -> Option<String> { default_opener_of(argument) }
    fn default_opener_for_type(&self, argument: &str) -> Option<String> { default_opener_for_type_of(argument) }
    fn picker_page(&self, app: &str, picker_id: &str) -> deskhand_core::PickerPage { picker::page_of(app, picker_id) }

    fn own_name(&self, app: &str) -> Option<String> {
        // several instances have one own name only if they all have the same one
        let mut names = policy_pids(app).into_iter().map(|p| exe_path(p).and_then(|e| own_bundle_name(&e)));
        let first = names.next()??;
        names.all(|n| n.as_deref() == Some(first.as_str())).then_some(first)
    }

    fn unavailable_detail(&self, app: &str) -> Option<String> { take_unavailable_detail(app) }

    fn empty_tree_cause(&self, app: &str) -> Option<deskhand_core::EmptyTreeCause> {
        if !ax::trusted() {
            return Some(deskhand_core::EmptyTreeCause::MissingAccessibility);
        }
        if matches!((current_uid(), console_uid()), (Some(m), Some(c)) if m != c) {
            return Some(deskhand_core::EmptyTreeCause::OtherAccountOrIntegrity);
        }
        if let Some(pid) = pid_of(app) {
            if let (Some(mine), Some(theirs)) = (current_uid(), process_uid(pid)) {
                if mine != theirs {
                    return Some(deskhand_core::EmptyTreeCause::OtherAccountOrIntegrity);
                }
            }
            if self.is_electron(app) || deskhand_core::looks_like_chromium_app(app) {
                return Some(deskhand_core::EmptyTreeCause::ElectronOptIn);
            }
            if let Some(root) = ax::app_root(pid) {
                let wins: Vec<_> = ax::children(&root)
                    .into_iter()
                    .filter(|c| ax::string_attr(c, "AXRole").as_deref() == Some("AXWindow"))
                    .collect();
                if !wins.is_empty() && wins.iter().all(|w| ax::bool_attr(w, "AXMinimized") == Some(true)) {
                    return Some(deskhand_core::EmptyTreeCause::WindowMinimized);
                }
            }
        }
        None
    }

    fn diagnostics(&self) -> Vec<Check> {
        let ax_ok = ax::trusted();
        let sr_ok = ax::screen_recording();
        let lookup = pid_of("Finder").is_some();
        let front = frontmost_app();
        let mut checks = doctor_checks(ax_ok, sr_ok, front.as_deref(), lookup);
        checks.push(console_user_check(current_uid(), console_uid()));
        checks.push(Check::new("user stop", true, "armed: pressing Escape twice quickly stops every action until `deskhand resume` (the key's state is polled; no event tap)"));
        checks
    }
}

#[cfg(not(target_os = "macos"))]
impl Platform for MacPlatform {
    fn tree(&self, _: &str) -> Result<Node, ErrorCode> { Err(ErrorCode::Unsupported) }
    fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { Err(ErrorCode::Unsupported) }

    fn diagnostics(&self) -> Vec<Check> {
        vec![Check::new("platform", false, "the macOS backend only runs on macOS")]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::idle_enough;

    #[test]
    fn only_a_window_that_is_neither_minimized_nor_hidden_is_said_to_be_on_another_space() {
        // (known to the window server, on screen, app hidden, AXMinimized as listed) -> verdict
        let cases = [
            (false, false, Some(false), None, None),
            (true, true, Some(false), Some(false), Some(true)),
            (true, true, Some(false), None, Some(true)),
            (true, false, Some(false), None, Some(false)),
            // minimized: listed by accessibility as minimized, and not on screen: not "another Space"
            (true, false, Some(false), Some(true), None),
            // hidden app: not on screen for that reason
            (true, false, Some(true), None, None),
            // not on screen yet listed, not minimized: cannot tell why
            (true, false, Some(false), Some(false), None),
            // hidden not read
            (true, false, None, None, None),
        ];
        for (known, on, hidden, min, want) in cases {
            assert_eq!(space_verdict(known, on, hidden, min), want, "known {known} on {on} hidden {hidden:?} minimized {min:?}");
        }
    }

    fn units(s: &str) -> Vec<u16> { s.encode_utf16().collect() }

    #[test]
    fn open_resource_hands_over_only_an_address_or_an_absolute_path_and_a_plain_app_name() {
        // nothing here reaches `open`: each is refused first
        for bad in ["-a Calculator", "", "relative/x", "file:///x", "javascript:alert(1)", "/ok\nx", "https://a.test/\u{7}"] {
            assert_eq!(open_resource(bad, None, false).unwrap_err(), ErrorCode::InvalidInput, "{bad:?}");
        }
        for app in ["-g", "/Applications/Safari.app", "", "Sa\nfari"] {
            assert_eq!(open_resource("https://a.test/", Some(app), false).unwrap_err(), ErrorCode::InvalidInput, "{app:?}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_missing_file_has_the_default_app_of_its_kind_as_an_existing_one_has() {
        // Launch Services lookups only: nothing is opened. A missing file's URL has no default app (-10814); its kind does
        let dir = std::env::temp_dir().join(format!("deskhand-opener-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let there = dir.join("there.txt");
        std::fs::write(&there, "x").unwrap();
        let missing = dir.join("missing.txt").display().to_string();
        assert_eq!(default_opener_of(&missing), None, "the URL of a missing file has none");
        let by_kind = default_opener_for_type_of(&missing);
        assert!(by_kind.is_some(), "a .txt file has a default app");
        assert_eq!(default_opener_of(&there.display().to_string()), by_kind, "the same app as for an existing file of that kind");
        assert_eq!(default_opener_for_type_of("https://a.test/x.txt"), None, "an address is not a file");
        assert_eq!(default_opener_for_type_of(&dir.join("no-extension").display().to_string()), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_address_is_written_so_the_lookup_can_read_what_open_would_open() {
        assert_eq!(encode_for_lookup("https://a.test/日本?q=a b|c"), "https://a.test/%E6%97%A5%E6%9C%AC?q=a%20b%7Cc");
        assert_eq!(encode_for_lookup("https://a.test/%41?x=1&y=2#f"), "https://a.test/%41?x=1&y=2#f", "an escape already there and the URL's own marks stay");
        assert_eq!(encode_for_lookup("mailto:a@b.test?subject=hi there"), "mailto:a@b.test?subject=hi%20there");
    }

    #[test]
    fn typed_text_is_split_at_the_keys_that_can_move_the_focus() {
        use TypeStep::{Chars, Key};
        assert_eq!(typing_steps("user\tpass\nx").unwrap(), vec![Chars(units("user")), Key(KEY_TAB), Chars(units("pass")), Key(KEY_RETURN), Chars(units("x"))]);
        assert_eq!(typing_steps("a\r\nb").unwrap(), vec![Chars(units("a")), Key(KEY_RETURN), Chars(units("b"))], "a CRLF is one Return");
        assert_eq!(typing_steps("\n\n").unwrap(), vec![Key(KEY_RETURN), Key(KEY_RETURN)]);
        assert_eq!(typing_steps("hello").unwrap(), vec![Chars(units("hello"))]);
        // long runs go in chunks of at most 16 UTF-16 units, and an emoji (two units) is never cut
        let long = "x".repeat(15) + "😀" + &"y".repeat(20);
        let steps = typing_steps(&long).unwrap();
        assert!(steps.iter().all(|s| matches!(s, Chars(u) if u.len() <= MAX_CHUNK_UNITS)), "{steps:?}");
        let joined: Vec<u16> = steps.iter().flat_map(|s| if let Chars(u) = s { u.clone() } else { vec![] }).collect();
        assert_eq!(String::from_utf16(&joined).unwrap(), long);
        assert!(typing_steps("").unwrap().is_empty());
    }

    #[test]
    fn the_focused_control_is_read_again_before_every_step_that_follows_return_or_tab() {
        let steps = typing_steps("name\tsecret\n\nok").unwrap();
        // Chars(name) Key(tab) Chars(secret) Key(ret) Key(ret) Chars(ok)
        let marks: Vec<bool> = (0..steps.len()).map(|i| recheck_before(&steps, i)).collect();
        assert_eq!(marks, vec![false, false, true, false, true, true]);
        assert!(!recheck_before(&typing_steps("plain text, no keys").unwrap(), 0));
        // a chunk boundary alone is not a reason: the focus cannot have moved
        let long = typing_steps(&"x".repeat(40)).unwrap();
        assert!(long.len() > 1 && (0..long.len()).all(|i| !recheck_before(&long, i)));
    }

    #[test]
    fn every_line_break_is_return_and_every_other_control_character_is_refused() {
        use CharKind::{Key, Plain, Refused};
        for (c, want) in [
            ('a', Plain), (' ', Plain), ('é', Plain), ('😀', Plain), ('\u{200b}', Plain), ('\u{a0}', Plain),
            ('\n', Key(KEY_RETURN)), ('\r', Key(KEY_RETURN)), ('\u{0b}', Key(KEY_RETURN)), ('\u{0c}', Key(KEY_RETURN)),
            ('\u{85}', Key(KEY_RETURN)), ('\u{2028}', Key(KEY_RETURN)), ('\u{2029}', Key(KEY_RETURN)),
            ('\t', Key(KEY_TAB)),
            ('\u{0}', Refused), ('\u{1}', Refused), ('\u{8}', Refused), ('\u{1b}', Refused), ('\u{7f}', Refused), ('\u{9f}', Refused),
        ] {
            assert_eq!(char_kind(c), want, "U+{:04X}", c as u32);
        }
        // every control character is accounted for: it is a key or it is refused, never typed as it is
        assert!((0..=0x9fu32).filter_map(char::from_u32).filter(|c| c.is_control()).all(|c| char_kind(c) != CharKind::Plain));
        // the separators run through the splitter as Return, and text with a refused character sends nothing at all
        use TypeStep::{Chars, Key as K};
        assert_eq!(typing_steps("a\u{2028}b\u{2029}c\u{0b}d\u{0c}e\u{85}f").unwrap().iter().filter(|s| **s == K(KEY_RETURN)).count(), 5);
        assert_eq!(typing_steps("ab\u{1b}cd"), None);
        assert_eq!(typing_steps("x\u{0}"), None);
        assert_eq!(typing_steps("a\u{2028}"), Some(vec![Chars(units("a")), K(KEY_RETURN)]));
    }

    #[test]
    fn after_return_or_tab_typing_goes_on_only_to_a_settled_text_control_that_is_not_a_password_field() {
        use StopWhy::{NotEditable, NotSettled, Secure};
        let ok = Ok(());
        for (key, before, moved, now, secure, want) in [
            // moved to a text control: fine
            (KEY_TAB, "AXTextField", true, "AXTextField", false, ok),
            (KEY_TAB, "AXTextField", true, "AXTextArea", false, ok),
            (KEY_RETURN, "AXTextField", true, "AXComboBox", false, ok),
            (KEY_TAB, "AXTextField", true, "AXSearchField", false, ok),
            // moved, but not somewhere the text belongs
            (KEY_TAB, "AXTextField", true, "AXSecureTextField", true, Err(Secure)),
            (KEY_TAB, "AXTextField", true, "AXTextField", true, Err(Secure)),
            (KEY_TAB, "AXTextField", true, "AXButton", false, Err(NotEditable)),
            (KEY_TAB, "AXTextField", true, "AXCheckBox", false, Err(NotEditable)),
            (KEY_RETURN, "AXTextField", true, "AXWindow", false, Err(NotEditable)),
            (KEY_TAB, "AXTextField", true, "", false, Err(NotEditable)),
            // not moved: only a text area taking Return keeps the focus; anywhere else it may not have moved yet
            (KEY_RETURN, "AXTextArea", false, "AXTextArea", false, ok),
            (KEY_RETURN, "AXTextField", false, "AXTextField", false, Err(NotSettled)),
            (KEY_TAB, "AXTextArea", false, "AXTextArea", false, Err(NotSettled)),
            (KEY_RETURN, "AXComboBox", false, "AXComboBox", false, Err(NotSettled)),
            (KEY_RETURN, "", false, "", false, Err(NotSettled)),
        ] {
            assert_eq!(focus_verdict(key, before, moved, now, secure, false), want, "key {key} in {before:?}, moved {moved}, now {now:?}, secure {secure}");
        }
        assert_eq!(focus_verdict(KEY_TAB, "AXTextField", true, "AXSecureTextField", true, true), Ok(()), "type_secret may follow the focus into a secure field");
        assert_eq!(focus_verdict(KEY_TAB, "AXTextField", true, "AXButton", false, true), Err(NotEditable), "a secret still does not follow the focus onto a button");
        assert!(["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"].iter().all(|r| editable_text_role(r)));
        assert!(!["AXSecureTextField", "AXButton", "AXStaticText", "AXGroup", "AXWebArea", ""].iter().any(|r| editable_text_role(r)));
    }

    #[test]
    fn the_count_of_what_was_typed_before_a_stop_is_in_characters() {
        let steps = typing_steps("ab\t😀c\nd").unwrap(); // Chars(ab) Tab Chars(😀c) Return Chars(d)
        assert_eq!(steps.len(), 5);
        assert_eq!([0, 1, 2, 3, 4, 5].map(|n| typed_chars(&steps, n)), [0, 2, 3, 5, 6, 7]);
    }

    #[test]
    fn every_failing_doctor_check_says_what_to_do() {
        let cs = doctor_checks(false, false, None, false);
        assert_eq!(cs.len(), 4);
        for c in &cs {
            assert!(!c.ok);
            assert!(c.fix.as_deref().is_some_and(|f| !f.is_empty()), "{} has no fix", c.name);
        }
        let ax = cs.iter().find(|c| c.name == "accessibility").unwrap().fix.clone().unwrap();
        assert!(ax.contains("System Settings > Privacy & Security > Accessibility"), "{ax}");
        assert!(ax.contains("Privacy_Accessibility"), "{ax}");
        let sr = cs.iter().find(|c| c.name == "screen recording").unwrap().fix.clone().unwrap();
        assert!(sr.contains("Privacy & Security > Screen Recording") && sr.contains("Privacy_ScreenCapture"), "{sr}");
    }

    #[test]
    fn passing_doctor_checks_carry_no_fix() {
        let cs = doctor_checks(true, true, Some("Finder"), true);
        assert!(cs.iter().all(|c| c.ok && c.fix.is_none()));
    }

    const RUNNING: [&str; 4] = ["launchd", "Mail", "Google Chrome", "-f"];

    #[test]
    fn a_menu_item_is_read_from_what_accessibility_gives() {
        // (role, title, enabled, cmd char, cmd modifiers, mark, has children) -> the item, or None
        let item = |role, title, enabled, ch, mods, mark, kids| menu_item_from(role, title, enabled, ch, mods, mark, kids);
        let save = item("AXMenuItem", Some("Save As…"), Some(true), Some("S"), Some(1), None, false).unwrap();
        assert_eq!((save.title.as_str(), save.enabled, save.shortcut.as_deref(), save.submenu, save.mark), ("Save As…", true, Some("cmd+shift+s"), false, None));
        let disabled = item("AXMenuItem", Some("  Revert  "), Some(false), Some(""), None, Some(""), false).unwrap();
        assert_eq!((disabled.title.as_str(), disabled.enabled, disabled.shortcut, disabled.mark), ("Revert", false, None, None));
        let sub = item("AXMenuItem", Some("Export As"), None, None, None, None, true).unwrap();
        assert!(sub.enabled && sub.submenu, "an item that does not say is enabled; children mean a submenu");
        let bar = item("AXMenuBarItem", Some("File"), Some(true), None, None, None, true).unwrap();
        assert!(bar.submenu);
        let checked = item("AXMenuItem", Some("Wrap"), Some(true), None, None, Some("✓"), false).unwrap();
        assert_eq!(checked.mark.as_deref(), Some("✓"));
        let plain = item("AXMenuItem", Some("Trash"), Some(true), Some("\u{8}"), Some(0), None, false).unwrap();
        assert_eq!(plain.shortcut.as_deref(), Some("cmd+backspace"));
        // not items: a separator, a title of spaces, no title, and anything that is not a menu entry
        assert!(item("AXMenuItem", Some(""), Some(true), None, None, None, false).is_none());
        assert!(item("AXMenuItem", Some("   "), Some(true), None, None, None, false).is_none());
        assert!(item("AXMenuItem", None, Some(true), None, None, None, false).is_none());
        assert!(item("AXMenu", Some("File"), Some(true), None, None, None, true).is_none());
        assert!(item("AXButton", Some("File"), Some(true), None, None, None, false).is_none());
    }

    #[test]
    fn only_foreground_apps_whose_name_resolves_exactly_are_listed() {
        let list = concat!(
            " 1) \"loginwindow\" ASN:0x0-0x4004: \n    pid = 422 token=[x] type=\"UIElement\" flavor=3\n",
            " 2) \"Mail\" ASN:0x0-0x5005: \n    bundleID=\"com.apple.mail\"\n    pid = 412 token=[x] type=\"Foreground\" flavor=3\n",
            " 3) \"Ghost App\" ASN:0x0-0x6006: \n    pid = 9 token=[x] type=\"Foreground\" flavor=3\n",
            " 4) \"universalaccessd\" ASN:0x0-0xa00a: \n    pid = 627 token=[x] !signalled type=\"BackgroundOnly\" flavor=3\n",
            "10) \"Google Chrome\" ASN:0x0-0x7007: \n    pid = 977 token=[x] type=\"Foreground\" flavor=3\n",
        );
        assert_eq!(parse_foreground_apps(list), ["Mail", "Ghost App", "Google Chrome"]);
        // "Ghost App" has no process of that exact name, so `tree` could not open it: not offered
        assert_eq!(list_apps(list, |n| RUNNING.contains(&n)), ["Google Chrome", "Mail"]);
    }

    #[test]
    fn parse_front_gives_name_and_pid_and_falls_back_to_the_asn() {
        let info = "\"Hearth\" ASN:0x0-0x3f4df4a: (in front) \n    bundleID=[ NULL ]\n    pid = 412 !cgsConnection type=[ NULL ]\n";
        assert_eq!(parse_front("ASN:0x0-0x3f4df4a:\n", info).as_deref(), Some("Hearth [pid 412]"), "same form as the fast paths");
        let no_pid = "\"Hearth\" ASN:0x0-0x3f4df4a: (in front) \n    bundleID=[ NULL ]\n";
        assert_eq!(parse_front("ASN:0x0-0x3f4df4a:\n", no_pid).as_deref(), Some("Hearth [ASN:0x0-0x3f4df4a:]"));
        assert_eq!(parse_front("ASN:0x0-0x1:", "").as_deref(), Some("? [ASN:0x0-0x1:]"));
        assert_eq!(parse_front("", "x"), None);
        assert_eq!(parse_front("garbage", "x"), None);
    }

    #[test]
    fn main_process_is_the_innermost_bundle_in_contents_macos() {
        assert!(is_main_process_of("/Applications/Visual Studio Code.app/Contents/MacOS/Code", "Visual Studio Code"));
        assert!(is_main_process_of("/System/Applications/TextEdit.app/Contents/MacOS/TextEdit", "TextEdit"));
        assert!(!is_main_process_of("/Applications/Slack.app/Contents/Frameworks/Slack Helper.app/Contents/MacOS/Slack Helper", "Slack"), "a helper is not the app");
        assert!(is_main_process_of("/Applications/Slack.app/Contents/Frameworks/Slack Helper.app/Contents/MacOS/Slack Helper", "Slack Helper"));
        assert!(!is_main_process_of("/usr/bin/true", "true"));
        assert!(!is_main_process_of("/Applications/Foo.app/Contents/MacOS/sub/Foo", "Foo"));
    }

    #[test]
    fn the_launch_guard_hands_back_only_when_it_is_safe_to() {
        let (launched, previous, other) = (10, 20, 30);
        assert_eq!(launch_guard_step(Some(previous), launched, previous, Some(9.0)), None, "nothing happened yet");
        assert_eq!(launch_guard_step(None, launched, previous, Some(9.0)), None);
        assert_eq!(launch_guard_step(Some(launched), launched, previous, Some(9.0)), Some(true), "it came forward and the person is idle");
        assert_eq!(launch_guard_step(Some(launched), launched, previous, None), Some(true), "idle unreadable: act as the focus guard does");
        assert_eq!(launch_guard_step(Some(launched), launched, previous, Some(0.2)), Some(false), "the person is using the machine");
        assert_eq!(launch_guard_step(Some(other), launched, previous, Some(9.0)), Some(false), "the person went to a third app");
    }

    #[test]
    fn an_apps_own_name_is_its_innermost_bundle_never_an_outer_one() {
        assert_eq!(own_bundle_name("/Applications/Zen.app/Contents/MacOS/zen").as_deref(), Some("Zen"));
        assert_eq!(own_bundle_name("/Applications/Zen.app/Contents/Frameworks/Zen Helper.app/Contents/MacOS/Zen Helper").as_deref(), Some("Zen Helper"));
        assert_eq!(own_bundle_name("/Applications/Visual Studio Code.app/Contents/MacOS/Code").as_deref(), Some("Visual Studio Code"), "not the process name Code");
        assert_eq!(own_bundle_name("/usr/bin/true"), None);
    }

    #[test]
    fn the_window_to_photograph_is_the_biggest_ordinary_one_and_the_frontmost_of_equals() {
        let w = |id, layer, w, h| Win { id, layer, x: 0.0, y: 0.0, w, h, title: String::new() };
        let wins = [w(1, 25, 3000.0, 30.0), w(2, 0, 800.0, 600.0), w(3, 0, 1200.0, 900.0), w(4, 0, 20.0, 20.0), w(5, 3, 5000.0, 5000.0)];
        assert_eq!(pick_window(&wins).map(|x| x.id), Some(3), "not the menu bar strip, the sliver or a floating layer");
        assert_eq!(pick_window(&[w(1, 25, 3000.0, 30.0)]), None);
        assert_eq!(pick_window(&[]), None);
        // several documents of one app, all the same size: the list is front to back, the first is the one on top
        let docs = [w(10, 0, 586.0, 488.0), w(11, 0, 586.0, 488.0), w(12, 0, 586.0, 488.0)];
        assert_eq!(pick_window(&docs).map(|x| x.id), Some(10), "the frontmost of equals, not the backmost");
    }

    #[test]
    fn png_size_reads_the_header_and_refuses_anything_else() {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        b.extend_from_slice(&640u32.to_be_bytes());
        b.extend_from_slice(&480u32.to_be_bytes());
        assert_eq!(png_size(&b), Some((640, 480)));
        assert_eq!(png_size(&b[..20]), None);
        assert_eq!(png_size(b"GIF89a................................"), None);
    }

    #[test]
    fn a_web_page_is_recognised_by_its_content_area_in_the_ancestors() {
        assert!(roles_have_web_area(&["AXGroup", "AXWebArea", "AXScrollArea", "AXWindow"]));
        assert!(!roles_have_web_area(&["AXGroup", "AXSheet", "AXWindow", "AXApplication"]));
        assert!(!roles_have_web_area(&[]));
    }

    #[test]
    fn a_secret_with_a_tab_or_a_newline_is_not_typed_by_events() {
        for (text, moves) in [("plain-secret-1", false), ("with\ttab", true), ("with\nnewline", true), ("crlf\r\n", true), ("unicod\u{e9}", false)] {
            let steps = typing_steps(text).unwrap();
            assert_eq!(secret_moves_focus(&steps), moves, "{text:?}");
        }
    }

    #[test]
    fn only_app_names_can_be_launched() {
        assert!(launchable_name("TextEdit"));
        assert!(launchable_name("Visual Studio Code"));
        for bad in ["", "-a", "--args", "/Applications/Evil.app", "../x", "a\nb", &"x".repeat(129)] {
            assert!(!launchable_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn splice_replaces_the_selection_in_utf16_units() {
        assert_eq!(splice_utf16("hello", 5, 0, "!").as_deref(), Some("hello!"));
        assert_eq!(splice_utf16("hello", 1, 3, "ipp").as_deref(), Some("hippo"));
        assert_eq!(splice_utf16("a\u{1F600}b", 3, 0, "-").as_deref(), Some("a\u{1F600}-b"), "after the emoji's two units");
        assert_eq!(splice_utf16("a\u{1F600}b", 2, 0, "-"), None, "inside the emoji");
        assert_eq!(splice_utf16("abc", 2, 5, "x"), None, "past the end");
    }

    #[test]
    fn only_command_chords_need_the_app_in_front() {
        let chord = |s: &str| deskhand_core::parse_chord(s).unwrap().mods;
        assert!(needs_front(chord("cmd+a")));
        assert!(needs_front(chord("cmd+shift+z")));
        assert!(!needs_front(chord("a")));
        assert!(!needs_front(chord("ctrl+a")));
        assert!(!needs_front(chord("Left")));
        assert!(!needs_front(chord("alt+Left")));
    }

    fn win(pid: i32, layer: i32, x: f64, y: f64, w: f64, h: f64) -> StackWin { StackWin { pid, layer, alpha: 1.0, rect: Rect { x, y, w, h } } }

    #[test]
    fn the_topmost_window_at_a_point_decides() {
        // front to back: app 2's panel over app 1's window, then app 3's big window behind
        let stack = [win(2, 0, 100.0, 100.0, 50.0, 50.0), win(1, 0, 0.0, 0.0, 400.0, 300.0), win(3, 0, 0.0, 0.0, 2000.0, 1000.0)];
        assert_eq!(hit_test(&stack, 1, 10.0, 10.0), Hit::Ours);
        assert_eq!(hit_test(&stack, 1, 120.0, 120.0), Hit::Covered(2), "another app's window is on top of ours there");
        assert_eq!(hit_test(&stack, 2, 120.0, 120.0), Hit::Ours);
        assert_eq!(hit_test(&stack, 1, 800.0, 500.0), Hit::Covered(3), "only another app's window is there");
        assert_eq!(hit_test(&stack, 1, 5000.0, 5000.0), Hit::Nobody);
        assert_eq!(hit_test(&[], 1, 0.0, 0.0), Hit::Nobody);
        // a window behind another of ours is still ours
        let two = [win(1, 0, 0.0, 0.0, 100.0, 100.0), win(1, 0, 0.0, 0.0, 500.0, 500.0)];
        assert_eq!(hit_test(&two, 1, 300.0, 300.0), Hit::Ours);
    }

    #[test]
    fn window_edges_follow_screen_rules() {
        let stack = [win(1, 0, 10.0, 20.0, 100.0, 50.0)];
        assert_eq!(hit_test(&stack, 1, 10.0, 20.0), Hit::Ours, "left and top edges are inside");
        assert_eq!(hit_test(&stack, 1, 109.9, 69.9), Hit::Ours);
        assert_eq!(hit_test(&stack, 1, 110.0, 30.0), Hit::Nobody, "right edge is outside");
        assert_eq!(hit_test(&stack, 1, 50.0, 70.0), Hit::Nobody, "bottom edge is outside");
        assert_eq!(hit_test(&stack, 1, 9.9, 30.0), Hit::Nobody);
        assert_eq!(hit_test(&stack, 1, -5.0, -5.0), Hit::Nobody, "negative coordinates (another display) are ordinary points");
        let left_display = [win(1, 0, -1440.0, 0.0, 1440.0, 900.0)];
        assert_eq!(hit_test(&left_display, 1, -700.0, 400.0), Hit::Ours);
    }

    #[test]
    fn other_layers_cover_us_but_the_cursor_image_and_invisible_windows_do_not() {
        // the menu bar (layer 24, owned by the window server, pid 1) is over our window at the top edge
        let bar = [win(77, 24, 0.0, 0.0, 1440.0, 24.0), win(1, 0, 0.0, 0.0, 1440.0, 900.0)];
        assert_eq!(hit_test(&bar, 1, 100.0, 10.0), Hit::Covered(77));
        assert_eq!(hit_test(&bar, 1, 100.0, 100.0), Hit::Ours);
        // a floating panel of ours above our window is ours
        assert_eq!(hit_test(&[win(1, 3, 0.0, 0.0, 50.0, 50.0), win(1, 0, 0.0, 0.0, 500.0, 500.0)], 1, 10.0, 10.0), Hit::Ours);
        // the system's cursor image sits above everything and is not content
        let cursor = [win(77, CURSOR_LEVEL, 95.0, 95.0, 24.0, 24.0), win(1, 0, 0.0, 0.0, 500.0, 500.0)];
        assert_eq!(hit_test(&cursor, 1, 100.0, 100.0), Hit::Ours);
        assert_eq!(hit_test(&[win(77, CURSOR_LEVEL - 1, 0.0, 0.0, 500.0, 500.0), win(1, 0, 0.0, 0.0, 500.0, 500.0)], 1, 1.0, 1.0), Hit::Covered(77), "only the cursor level is skipped");
        // fully transparent and empty windows are skipped; a faint one still counts
        let mut clear = win(2, 0, 0.0, 0.0, 500.0, 500.0);
        clear.alpha = 0.0;
        assert_eq!(hit_test(&[clear.clone(), win(1, 0, 0.0, 0.0, 500.0, 500.0)], 1, 5.0, 5.0), Hit::Ours);
        clear.alpha = 0.01;
        assert_eq!(hit_test(&[clear, win(1, 0, 0.0, 0.0, 500.0, 500.0)], 1, 5.0, 5.0), Hit::Covered(2));
        assert_eq!(hit_test(&[win(2, 0, 5.0, 5.0, 0.0, 100.0), win(1, 0, 0.0, 0.0, 500.0, 500.0)], 1, 5.0, 10.0), Hit::Ours);
    }

    #[test]
    fn nothing_goes_out_unless_the_gate_says_so() {
        use ErrorCode::*;
        let ours = [Hit::Ours];
        // the app in front: fine
        assert_eq!(pointer_gate(true, Some(7), 7, &ours), Ok(()));
        // another app in front, or no way to tell: refused
        assert_eq!(pointer_gate(true, Some(8), 7, &ours), Err(ForegroundRequired));
        assert_eq!(pointer_gate(true, None, 7, &ours), Err(ForegroundRequired), "an unreadable front is not a yes");
        // a kind that does not need the front may go to a background app, but never onto another's window
        assert_eq!(pointer_gate(false, Some(8), 7, &ours), Ok(()));
        assert_eq!(pointer_gate(false, None, 7, &ours), Ok(()));
        assert_eq!(pointer_gate(false, Some(8), 7, &[Hit::Covered(8)]), Err(ForegroundRequired));
        assert_eq!(pointer_gate(true, Some(7), 7, &[Hit::Covered(8)]), Err(ForegroundRequired), "in front, but another app's window is over that point");
        assert_eq!(pointer_gate(true, Some(7), 7, &[Hit::Nobody]), Err(InvalidInput), "no window there at all");
        // every point of a drag is checked, not just the first
        assert_eq!(pointer_gate(true, Some(7), 7, &[Hit::Ours, Hit::Covered(9)]), Err(ForegroundRequired));
        assert_eq!(pointer_gate(true, Some(7), 7, &[Hit::Ours, Hit::Nobody]), Err(InvalidInput));
        assert_eq!(pointer_gate(true, Some(7), 7, &[Hit::Ours, Hit::Ours]), Ok(()));
        // the front is checked before the points
        assert_eq!(pointer_gate(true, Some(8), 7, &[Hit::Nobody]), Err(ForegroundRequired));
    }

    #[test]
    fn every_pointer_kind_needs_the_app_in_front_until_checked_live() {
        use deskhand_core::PointerArgs;
        let kind = |k: &str, more: &dyn Fn(&mut PointerArgs)| {
            let mut a = PointerArgs { kind: k.into(), x: Some(5), y: Some(5), ..Default::default() };
            more(&mut a);
            Pointer::parse(&a).unwrap()
        };
        let drag = |a: &mut PointerArgs| { a.to_x = Some(9); a.to_y = Some(9); };
        let scroll = |a: &mut PointerArgs| a.dy = Some(3);
        let none = |_: &mut PointerArgs| {};
        for p in [kind("click", &none), kind("double_click", &none), kind("triple_click", &none), kind("right_click", &none), kind("hover", &none), kind("drag", &drag), kind("scroll", &scroll)] {
            assert!(pointer_needs_front(&p), "{p:?}");
        }
    }

    #[test]
    fn a_click_is_a_move_then_numbered_press_release_pairs() {
        let at = |kind, button, click_state| MouseStep { kind, button, x: 10.0, y: 20.0, click_state };
        assert_eq!(click_plan(10.0, 20.0, Button::Left, 1), vec![at(MouseKind::Move, Button::Left, 0), at(MouseKind::Down, Button::Left, 1), at(MouseKind::Up, Button::Left, 1)]);
        let double = click_plan(10.0, 20.0, Button::Left, 2);
        assert_eq!(double.iter().map(|s| (s.kind, s.click_state)).collect::<Vec<_>>(),
            [(MouseKind::Move, 0), (MouseKind::Down, 1), (MouseKind::Up, 1), (MouseKind::Down, 2), (MouseKind::Up, 2)]);
        assert_eq!(click_plan(1.0, 1.0, Button::Left, 3).len(), 7);
        assert!(click_plan(1.0, 1.0, Button::Right, 1).iter().all(|s| s.button == Button::Right));
    }

    #[test]
    fn mouse_event_numbers_are_the_cg_ones() {
        assert_eq!([MouseKind::Down, MouseKind::Up, MouseKind::Move, MouseKind::Drag].map(|k| mouse_type(k, Button::Left)), [1, 2, 5, 6]);
        assert_eq!([MouseKind::Down, MouseKind::Up, MouseKind::Move, MouseKind::Drag].map(|k| mouse_type(k, Button::Right)), [3, 4, 5, 7]);
        assert_eq!((cg_button(Button::Left), cg_button(Button::Right)), (0, 1));
    }

    #[test]
    fn a_drag_presses_at_the_start_moves_with_the_button_down_and_releases_at_the_end() {
        let plan = drag_plan((100.0, 100.0), (400.0, 100.0));
        let first = plan.first().unwrap();
        assert_eq!((first.kind, first.x, first.y), (MouseKind::Move, 100.0, 100.0));
        assert_eq!((plan[1].kind, plan[1].x, plan[1].click_state), (MouseKind::Down, 100.0, 1));
        let last = plan.last().unwrap();
        assert_eq!((last.kind, last.x, last.y), (MouseKind::Up, 400.0, 100.0), "released exactly at the end");
        let moves: Vec<_> = plan[2..plan.len() - 1].iter().collect();
        assert!(moves.iter().all(|s| s.kind == MouseKind::Drag && s.button == Button::Left));
        assert_eq!(moves.len(), 20, "one step per 15 points");
        assert_eq!((moves.last().unwrap().x, moves.last().unwrap().y), (400.0, 100.0));
        assert!(moves.windows(2).all(|w| w[1].x > w[0].x), "moves forward");
        // short and very long drags still get a sane number of steps
        assert_eq!(drag_path((0.0, 0.0), (1.0, 0.0)).len(), 4);
        assert_eq!(drag_path((0.0, 0.0), (5000.0, 5000.0)).len(), 40);
        assert_eq!(drag_path((50.0, 50.0), (-100.0, 10.0)).last(), Some(&(-100.0, 10.0)));
    }

    #[test]
    fn a_scroll_is_small_wheel_steps_that_add_up_to_exactly_the_amount() {
        let (units, ev) = wheel_plan(0, 12, ScrollUnit::Lines);
        assert_eq!(units, 1);
        assert_eq!(ev.len(), 3, "5 lines per event");
        assert_eq!(ev.iter().map(|e| e.0).sum::<i32>(), -12, "down is a negative vertical wheel in CG");
        assert!(ev.iter().all(|e| e.1 == 0));
        let (units, ev) = wheel_plan(0, -250, ScrollUnit::Pixels);
        assert_eq!(units, 0);
        assert_eq!(ev.iter().map(|e| e.0).sum::<i32>(), 250, "up is positive");
        assert_eq!(ev.len(), 3);
        // both axes, uneven amounts
        let (_, ev) = wheel_plan(7, -13, ScrollUnit::Lines);
        assert_eq!((ev.iter().map(|e| e.0).sum::<i32>(), ev.iter().map(|e| e.1).sum::<i32>()), (13, -7), "right is a negative horizontal wheel");
        assert!(ev.iter().all(|e| e.0.abs() <= WHEEL_CHUNK_LINES && e.1.abs() <= WHEEL_CHUNK_LINES));
        // the smallest scroll is one event
        assert_eq!(wheel_plan(1, 0, ScrollUnit::Lines), (1, vec![(0, -1)]));
        // the largest allowed amounts stay in bounds
        let (_, ev) = wheel_plan(0, deskhand_core::MAX_SCROLL_PIXELS, ScrollUnit::Pixels);
        assert_eq!(ev.iter().map(|e| e.0).sum::<i32>(), -deskhand_core::MAX_SCROLL_PIXELS);
        assert!(ev.len() <= 60);
    }

    #[test]
    fn the_person_is_waited_for_before_anything_is_checked_or_sent() {
        use std::cell::RefCell;
        let log = RefCell::new(vec![]);
        let run = |idle: Result<(), ErrorCode>, gate: Result<u8, ErrorCode>| {
            log.borrow_mut().clear();
            let r = yield_then_gate_then_send(
                || { log.borrow_mut().push("idle"); idle },
                || { log.borrow_mut().push("gate"); gate },
                |n| { log.borrow_mut().push("send"); Ok(n) },
            );
            (r, log.borrow().clone())
        };
        assert_eq!(run(Ok(()), Ok(7)), (Ok(7), vec!["idle", "gate", "send"]), "the order is wait, check, send");
        assert_eq!(run(Err(ErrorCode::UserActive), Ok(7)), (Err(ErrorCode::UserActive), vec!["idle"]), "a busy person: nothing is even checked");
        assert_eq!(run(Ok(()), Err(ErrorCode::ForegroundRequired)), (Err(ErrorCode::ForegroundRequired), vec!["idle", "gate"]), "a refused point sends nothing");
        assert_eq!(run(Ok(()), Err(ErrorCode::InvalidInput)).1, vec!["idle", "gate"]);
    }

    #[test]
    fn the_person_must_be_idle_before_we_send_input() {
        assert!(!idle_enough(Some(0.0)));
        assert!(!idle_enough(Some(0.34)));
        assert!(idle_enough(Some(0.35)));
        assert!(idle_enough(Some(30.0)));
        assert!(idle_enough(None), "unreadable idle time: nothing to compare with");
    }

    #[test]
    fn keycodes_follow_the_us_layout_and_flags_combine() {
        assert_eq!(mac_keycode(Key::Char('a')), Some(0));
        assert_eq!(mac_keycode(Key::Char('v')), Some(9));
        assert_eq!(mac_keycode(Key::Char('0')), Some(29));
        assert_eq!(mac_keycode(Key::Named(Named::Return)), Some(36));
        assert_eq!(mac_keycode(Key::Named(Named::F(1))), Some(122));
        assert_eq!(mac_keycode(Key::Named(Named::F(12))), Some(111));
        assert_eq!(mac_keycode(Key::Char('\u{e9}')), None);
        let all = Mods { cmd: true, ctrl: true, alt: true, shift: true };
        assert_eq!(mac_flags(all), 0x100000 | 0x40000 | 0x80000 | 0x20000);
        assert_eq!(mac_flags(Mods::default()), 0);
        // every letter and digit has a distinct code
        let mut seen = std::collections::HashSet::new();
        for c in ('a'..='z').chain('0'..='9') { assert!(seen.insert(mac_keycode(Key::Char(c)).unwrap()), "{c}"); }
    }

    #[test]
    fn utf16_range_counts_in_the_units_the_api_uses() {
        assert_eq!(utf16_range("hello", 1, 3), Some((1, 3, "ell".into())));
        // an emoji is two UTF-16 units but one character
        assert_eq!(utf16_range("a\u{1F600}bc", 2, 2), Some((3, 2, "bc".into())));
        assert_eq!(utf16_range("a\u{1F600}bc", 1, 1), Some((1, 2, "\u{1F600}".into())));
        assert_eq!(utf16_range("abc", 3, 0), Some((3, 0, String::new())), "the caret may sit at the very end");
        assert_eq!(utf16_range("abc", 2, 2), None, "past the end");
        assert_eq!(utf16_range("abc", usize::MAX, 2), None, "no overflow");
    }

    #[test]
    fn electron_framework_folder_is_found_from_the_executable_path() {
        assert_eq!(electron_framework_path("/Applications/Slack.app/Contents/MacOS/Slack").as_deref(),
            Some("/Applications/Slack.app/Contents/Frameworks/Electron Framework.framework"));
        // a helper process inside the bundle maps to the outer app, not to itself
        assert_eq!(electron_framework_path("/Applications/Slack.app/Contents/MacOS/Slack Helper").as_deref(),
            Some("/Applications/Slack.app/Contents/Frameworks/Electron Framework.framework"));
        assert_eq!(electron_framework_path("/usr/bin/true"), None);
    }

    #[test]
    fn bundle_names_come_from_the_app_folders_in_the_path() {
        assert_eq!(bundle_names("/Applications/Microsoft Teams.app/Contents/MacOS/MSTeams"), ["Microsoft Teams"]);
        assert_eq!(
            bundle_names("/Applications/Zen.app/Contents/Frameworks/Zen Helper.app/Contents/MacOS/Zen Helper"),
            ["Zen", "Zen Helper"],
        );
        assert!(bundle_names("/usr/bin/true").is_empty());
        assert!(bundle_names("/tmp/.app/x").is_empty(), "an empty name is not a name");
        assert_eq!(bundle_names("/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder"), ["Finder"]);
    }

    #[test]
    fn a_long_list_is_read_by_its_visible_rows_and_header_and_ids_keep_their_real_positions() {
        // 5,000 rows, the header after them (as Finder lays them out), 40 rows on screen
        let visible: Vec<usize> = (100..140).collect();
        let (keep, hidden) = visible_children(5_003, &visible, Some(5_002)).unwrap();
        assert_eq!(keep.len(), 41);
        assert_eq!(keep.first(), Some(&100), "ids stay the real child index");
        assert_eq!(keep.last(), Some(&5_002), "the header is kept, in order");
        assert_eq!(hidden, 5_003 - 41, "columns and scrolled-out rows are counted, not read");
        // nothing visible reported, or everything visible: read them all, as before
        assert_eq!(visible_children(500, &[], None), None);
        assert_eq!(visible_children(30, &(0..30).collect::<Vec<_>>(), None), None);
        // an index past the end (the list changed while we looked) is ignored, never trusted
        let (keep, _) = visible_children(50, &[3, 4, 99], Some(60)).unwrap();
        assert_eq!(keep, vec![3, 4]);
    }

    #[test]
    fn only_what_is_clear_of_the_visible_area_counts_as_scrolled_out() {
        let win = Rect { x: 0.0, y: 0.0, w: 800.0, h: 600.0 };
        let r = |y: f64, h: f64| Some(Rect { x: 10.0, y, w: 100.0, h });
        assert!(!off_screen(r(100.0, 20.0), Some(win)), "inside");
        assert!(!off_screen(r(590.0, 40.0), Some(win)), "half in view is in view");
        assert!(off_screen(r(700.0, 20.0), Some(win)), "below the window");
        assert!(off_screen(r(600.0, 20.0), Some(win)), "touching an edge is not overlapping");
        assert!(!off_screen(r(700.0, 0.0), Some(win)), "zero-size wrappers are never judged");
        assert!(!off_screen(None, Some(win)), "no frame, no verdict");
        assert!(!off_screen(r(700.0, 20.0), None), "nothing to compare with");
    }

    #[test]
    fn the_visible_area_narrows_through_the_window_and_scroll_areas_only() {
        let win = Rect { x: 0.0, y: 0.0, w: 800.0, h: 600.0 };
        let scroll = Rect { x: 0.0, y: 50.0, w: 400.0, h: 300.0 };
        let content = Rect { x: 0.0, y: -2000.0, w: 400.0, h: 6000.0 };
        let in_window = clip_for_children(1, "AXWindow", Some(win), None);
        assert_eq!(in_window, Some(win));
        let in_scroll = clip_for_children(3, "AXScrollArea", Some(scroll), in_window);
        assert_eq!(in_scroll, Some(scroll));
        // the list inside a scroll area is as tall as its whole content: it must not widen the view
        assert_eq!(clip_for_children(4, "AXOutline", Some(content), in_scroll), in_scroll);
        // a group with no frame leaves the area alone
        assert_eq!(clip_for_children(5, "AXGroup", None, in_scroll), in_scroll);
        // a scroll area larger than the window is cut to the window
        let big = Rect { x: -50.0, y: -50.0, w: 2000.0, h: 2000.0 };
        assert_eq!(clip_for_children(2, "AXScrollArea", Some(big), in_window), Some(win));
    }

    #[test]
    fn the_pid_comes_out_of_a_frontmost_identity_and_nothing_else_does() {
        assert_eq!(pid_from_identity("Notes [pid 412]"), Some(412));
        assert_eq!(pid_from_identity("Google Chrome [pid 977]"), Some(977));
        assert_eq!(pid_from_identity("Weird [pid 1] name [pid 55]"), Some(55));
        assert_eq!(pid_from_identity("Hearth [ASN:0x0-0x3f4df4a:]"), None, "the lsappinfo form cannot be brought forward");
        assert_eq!(pid_from_identity("Notes [pid 0]"), None);
        assert_eq!(pid_from_identity("Notes [pid x]"), None);
        assert_eq!(pid_from_identity("Notes"), None);
    }

    /// Manual: pulls Finder in front of whatever is there, then brings that back through `AXFrontmost`,
    /// printing how long each step takes. Visible on screen, so not part of a normal run:
    /// `cargo test -p deskhand-platform-macos -- --ignored --nocapture bring_back`
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn bring_back_the_previous_app_through_axfrontmost() {
        let original = frontmost_app().expect("a frontmost app");
        eprintln!("front now: {original}");
        let _ = std::process::Command::new("osascript").args(["-e", "tell application \"Finder\" to activate"]).status();
        let t = std::time::Instant::now();
        while frontmost_app().as_deref() == Some(original.as_str()) && t.elapsed().as_secs() < 3 { std::thread::sleep(std::time::Duration::from_millis(10)); }
        eprintln!("Finder in front after {} ms: {:?}", t.elapsed().as_millis(), frontmost_app());
        let t = std::time::Instant::now();
        let accepted = bring_to_front(&original);
        eprintln!("bring_to_front returned {accepted} after {} ms", t.elapsed().as_millis());
        while frontmost_app().as_deref() != Some(original.as_str()) && t.elapsed().as_secs() < 4 { std::thread::sleep(std::time::Duration::from_millis(10)); }
        eprintln!("front is {:?} after {} ms", frontmost_app(), t.elapsed().as_millis());
    }

    #[cfg(target_os = "macos")]
    /// The front app we report must be the one Launch Services reports. A window-based guess passed
    /// every other test and was wrong whenever the front app had no window on the current Space.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_front_app_is_the_one_launch_services_names() {
        let ls_pid = || -> Option<i32> {
            let o = std::process::Command::new("lsappinfo").arg("front").output().ok()?;
            let asn = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if !asn.starts_with("ASN:") { return None; }
            let i = std::process::Command::new("lsappinfo").args(["info", "-only", "pid", &asn]).output().ok()?;
            let t = String::from_utf8_lossy(&i.stdout).to_string();
            t.split_once("pid = ")?.1.split_whitespace().next()?.parse().ok()
        };
        // the user may switch apps between the two reads: agree once in a few tries
        let agreed = (0..6).any(|_| {
            let (a, b) = (ls_pid(), frontmost_app().as_deref().and_then(pid_from_identity));
            std::thread::sleep(std::time::Duration::from_millis(60));
            a.is_none() || a == b // no GUI session (CI): nothing to compare
        });
        assert!(agreed, "our front app disagrees with Launch Services");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn user_idle_time_is_readable() {
        let s = ax::user_idle_secs().expect("the HID idle time");
        assert!((0.0..10.0 * 365.0 * 86_400.0).contains(&s));
    }

    #[test]
    fn labels_fall_back_from_title_to_description() {
        assert_eq!(pick_label(Some("OK".into()), Some("confirm".into())), "OK");
        assert_eq!(pick_label(None, Some("Back".into())), "Back");
        assert_eq!(pick_label(Some(String::new()), Some("Back".into())), "Back");
        assert_eq!(pick_label(None, None), "");
    }

    #[test]
    fn values_show_state_but_never_a_password_and_not_scroll_noise() {
        let v = |role, sub: Option<&str>, raw| value_text(role, sub, Some(raw));
        assert_eq!(v("AXTextField", None, RawValue::Text("hi".into())).as_deref(), Some("hi"));
        assert_eq!(v("AXTextField", None, RawValue::Text(String::new())), None);
        assert_eq!(v("AXCheckBox", None, RawValue::Int(1)).as_deref(), Some("1"));
        assert_eq!(v("AXSlider", None, RawValue::Float(0.5)).as_deref(), Some("0.5"));
        assert_eq!(v("AXSlider", None, RawValue::Float(2.0)).as_deref(), Some("2"));
        assert_eq!(v("AXCheckBox", None, RawValue::Bool(true)).as_deref(), Some("1"));
        assert_eq!(v("AXScrollBar", None, RawValue::Float(0.18)), None);
        assert_eq!(v("AXRulerMarker", None, RawValue::Int(8)), None);
        // a password's text is never shown, whichever way it is marked
        assert_eq!(v("AXTextField", Some("AXSecureTextField"), RawValue::Text("hunter2".into())), None);
        assert_eq!(v("AXSecureTextField", None, RawValue::Text("hunter2".into())), None);
        assert_eq!(value_text("AXTextField", None, None), None);
    }

    #[test]
    fn password_fields_are_recognised_by_subrole_or_role() {
        assert!(is_secure("AXTextField", Some("AXSecureTextField")));
        assert!(is_secure("AXSecureTextField", None));
        assert!(!is_secure("AXTextField", Some("AXSearchField")));
        assert!(!is_secure("AXTextField", None));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn process_lookup_works_without_ps() {
        let me = std::process::id() as i32;
        let name = exe_name(me).expect("own executable name");
        assert_eq!(std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy(), name);
        assert_eq!(pid_of(&name), Some(me));
        assert_eq!(pid_of("no such process name xyzzy"), None);
        assert_eq!(pid_of(".*"), None); // never a pattern
        assert!(pid_of("launchd") == Some(1));
    }

    #[test]
    fn unknown_app_is_an_error() {
        assert!(MacPlatform.tree("NoSuchApp").is_err());
    }

    #[test]
    fn a_different_account_is_named_as_the_cause() {
        let c = console_user_check(Some(502), Some(501));
        assert!(!c.ok && c.name == "user" && c.detail.contains("502") && c.detail.contains("501") && c.detail.contains("per user"), "{c:?}");
        assert!(console_user_check(Some(501), Some(501)).ok);
        // not knowing is not a failure: only a known mismatch is reported
        assert!(console_user_check(None, Some(501)).ok);
        assert!(console_user_check(Some(501), None).ok);
        assert!(console_user_check(None, None).ok);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_escape_key_state_can_be_read_without_sending_anything() {
        // a poll of the key's state: it may be anything (the person's hand is theirs), it must not crash
        let _ = ax::escape_down();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_stop_watcher_starts_and_reports_nothing_without_a_double_press() {
        assert!(!stop_monitor::take());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!stop_monitor::take());
    }

    #[test]
    fn diagnostics_always_reports() {
        assert!(!MacPlatform.diagnostics().is_empty());
    }

    // ---- zoom and quit_app: list_apps details ----
    const LIST: &str = concat!(
        " 1) \"loginwindow\" ASN:0x0-0x4004: \n    bundleID=\"com.apple.loginwindow\"\n    pid = 422 token=[x] type=\"UIElement\" flavor=3\n",
        " 2) \"Mail\" ASN:0x0-0x5005: \n    bundleID=\"com.apple.mail\"\n    bundle path=\"/System/Applications/Mail.app\"\n    executable path=\"/System/Applications/Mail.app/Contents/MacOS/Mail\"\n    pid = 412 token=[x] type=\"Foreground\" flavor=3\n",
        " 3) \"Ghost App\" ASN:0x0-0x6006: \n    bundleID=[ NULL ] \n    pid = 9 token=[x] type=\"Foreground\" flavor=3\n",
        " 4) \"Hearth\" ASN:0x0-0x6007: \n    bundleID=\"\"\n    pid = 77 token=[x] type=\"Foreground\" flavor=3\n",
        "10) \"Google Chrome\" ASN:0x0-0x7007: \n    bundleID=\"com.google.Chrome\"\n    bundle path=\"/Applications/Google Chrome.app\"\n    executable path=\"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome\"\n    pid = 977 token=[x] type=\"Foreground\" flavor=3\n",
    );

    #[test]
    fn the_bundle_id_comes_from_the_same_lsappinfo_entry_as_the_name() {
        let e: Vec<(String, Option<String>, Option<i32>)> = parse_foreground_entries(LIST).into_iter().map(|e| (e.name, e.bundle_id, e.pid)).collect();
        assert_eq!(e, [("Mail".to_string(), Some("com.apple.mail".to_string()), Some(412)), ("Ghost App".to_string(), None, Some(9)), ("Hearth".to_string(), None, Some(77)), ("Google Chrome".to_string(), Some("com.google.Chrome".to_string()), Some(977))],
            "a UIElement is not listed; `[ NULL ]` and an empty id are none; an id never leaks into the next entry");
        assert_eq!(parse_foreground_apps(LIST), ["Mail", "Ghost App", "Hearth", "Google Chrome"], "the names are what they were");
    }

    fn w(layer: i32, wd: f64, h: f64) -> Win { Win { id: 1, layer, x: 0.0, y: 0.0, w: wd, h, title: String::new() } }

    #[test]
    fn windows_are_counted_per_pid_and_only_ordinary_ones() {
        let all = vec![(412, w(0, 800.0, 600.0)), (412, w(0, 400.0, 300.0)), (412, w(25, 800.0, 20.0)), (412, w(0, 20.0, 20.0)), (977, w(0, 1000.0, 700.0))];
        assert_eq!((count_windows(&all, 412), count_windows(&all, 977), count_windows(&all, 5)), (2, 1, 0), "a menu-bar layer and a sliver are not windows");
    }

    /// What the process table says each pid runs.
    fn real_exes(pid: i32) -> Option<String> {
        match pid {
            412 => Some("/System/Applications/Mail.app/Contents/MacOS/Mail".into()),
            977 => Some("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into()),
            77 => Some("/Applications/Hearth.app/Contents/MacOS/Hearth".into()),
            320 => Some("/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder".into()),
            500 => Some("/Applications/Real.app/Contents/MacOS/Real".into()),
            900 => Some("/Applications/Evil.app/Contents/MacOS/Evil".into()),
            5 => Some("/Applications/X.app/Contents/MacOS/X".into()),
            _ => None,
        }
    }

    #[test]
    fn the_list_has_the_pid_the_name_resolves_to_and_leaves_out_what_does_not_resolve() {
        let pids = |n: &str| match n { "Mail" => vec![412], "Google Chrome" => vec![977], "Hearth" => vec![77], _ => vec![] };
        let exes = real_exes;
        let all = vec![(412, w(0, 800.0, 600.0)), (977, w(0, 800.0, 600.0)), (977, w(0, 300.0, 300.0))];
        let infos = app_infos_from(LIST, pids, exes, Some(&all), None);
        assert_eq!(infos.iter().map(deskhand_core::AppInfo::line).collect::<Vec<_>>(),
            ["Google Chrome  (com.google.Chrome, pid 977, 2 windows)", "Hearth  (pid 77, 0 windows)", "Mail  (com.apple.mail, pid 412, 1 window)"], "sorted by name; Ghost App has no process of that name, as in list_apps");
        // the names are the ones `list_apps` gives
        assert_eq!(infos.iter().map(|i| i.name.clone()).collect::<Vec<_>>(), list_apps(LIST, |n| !pids(n).is_empty()));
        // no window list: the count is not claimed
        let infos = app_infos_from(LIST, pids, exes, None, None);
        assert!(infos.iter().all(|i| i.windows.is_none()) && infos.iter().all(|i| i.pid.is_some()));
    }


    // ---- R3.5: frontmost, and several running instances of one app
    /// Two TextEdits (pids 600 and 700) and a Mail, as `lsappinfo list` would say it.
    fn two_textedit_list() -> String {
        let e = |name: &str, id: &str, pid: i32| format!(" 1) \"{name}\" ASN:0x0-0x{pid:x}: \n    bundleID=\"{id}\"\n    bundle path=\"/System/Applications/{name}.app\"\n    pid = {pid} token=[x] type=\"Foreground\" flavor=3\n");
        format!("{}{}{}", e("TextEdit", "com.apple.TextEdit", 700), e("Mail", "com.apple.mail", 412), e("TextEdit", "com.apple.TextEdit", 600))
    }
    fn textedit_exes(pid: i32) -> Option<String> {
        match pid {
            600 | 700 => Some("/System/Applications/TextEdit.app/Contents/MacOS/TextEdit".into()),
            _ => real_exes(pid),
        }
    }
    fn textedit_pids(n: &str) -> Vec<i32> { match n { "TextEdit" => vec![600, 700], "Mail" => vec![412], _ => vec![] } }

    #[test]
    fn two_instances_of_one_app_are_two_entries_numbered_in_pid_order_and_the_one_in_front_is_flagged() {
        let infos = app_infos_from(&two_textedit_list(), textedit_pids, textedit_exes, None, Some(700));
        assert_eq!(infos.iter().map(deskhand_core::AppInfo::line).collect::<Vec<_>>(),
            ["Mail  (com.apple.mail, pid 412)", "TextEdit#600  (com.apple.TextEdit, pid 600, instance 1)", "TextEdit#700  (com.apple.TextEdit, pid 700, instance 2, frontmost)"],
            "the lone Mail has no instance number; each TextEdit is addressed by its pid");
        assert_eq!(infos.iter().map(|i| i.frontmost).collect::<Vec<_>>(), [Some(false), Some(false), Some(true)]);
        // the front app is not one of those listed (a helper, the desktop): nobody is flagged, and it is not "unknown"
        let infos = app_infos_from(&two_textedit_list(), textedit_pids, textedit_exes, None, Some(1));
        assert!(infos.iter().all(|i| i.frontmost == Some(false)));
        // the front could not be read: unknown, not "no"
        let infos = app_infos_from(&two_textedit_list(), textedit_pids, textedit_exes, None, None);
        assert!(infos.iter().all(|i| i.frontmost.is_none()));
    }

    #[test]
    fn an_entry_of_another_process_that_forges_the_name_of_a_running_instance_is_not_listed_as_one() {
        // a pid that does not run an app of that name (the list says TextEdit, the process table says Evil) is dropped
        let forged = " 1) \"TextEdit\" ASN:0x0-0x1: \n    pid = 900 token=[x] type=\"Foreground\" flavor=3\n";
        assert!(app_infos_from(forged, textedit_pids, textedit_exes, None, None).is_empty(), "900 runs Evil, and the name resolves to 600 and 700");
        // the same pid listed twice is one entry
        let twice = format!("{0}{0}", " 1) \"Mail\" ASN:0x0-0x1: \n    pid = 412 token=[x] type=\"Foreground\" flavor=3\n");
        assert_eq!(app_infos_from(&twice, textedit_pids, textedit_exes, None, None).len(), 1);
    }

    #[test]
    fn the_plain_name_list_names_an_app_that_runs_twice_once() {
        assert_eq!(list_apps(&two_textedit_list(), |n| !textedit_pids(n).is_empty()), ["Mail", "TextEdit"]);
    }

    fn table<'a>(spec: &'a [(i32, &'a str, bool)]) -> (Vec<i32>, impl Fn(i32, &str) -> bool + 'a, impl Fn(i32) -> bool + 'a) {
        let pids = spec.iter().map(|(p, _, _)| *p).collect();
        (pids, move |p: i32, n: &str| spec.iter().any(|(q, name, _)| *q == p && *name == n), move |p: i32| spec.iter().any(|(q, _, app)| *q == p && *app))
    }

    #[test]
    fn a_bare_name_is_one_process_or_ambiguous_and_never_silently_the_lowest() {
        // two real apps called TextEdit: ambiguous, with both pids, in pid order
        let (pids, names, is_app) = table(&[(10, "launchd", false), (600, "TextEdit", true), (700, "TextEdit", true)]);
        assert_eq!(pick("TextEdit", &pids, &names, &is_app), Found::Many(vec![600, 700]));
        // an app and a same-named process that is not an app (a helper that is its own name): the app, even when it is the higher pid
        let (pids, names, is_app) = table(&[(300, "TextEdit", false), (700, "TextEdit", true)]);
        assert_eq!(pick("TextEdit", &pids, &names, &is_app), Found::One(700));
        // several processes of that name and none an app (the name of a helper): the lowest, as before
        let (pids, names, is_app) = table(&[(300, "Helper", false), (310, "Helper", false)]);
        assert_eq!(pick("Helper", &pids, &names, &is_app), Found::One(300));
        // one process, or none
        let (pids, names, is_app) = table(&[(600, "TextEdit", true)]);
        assert_eq!(pick("TextEdit", &pids, &names, &is_app), Found::One(600));
        assert_eq!(pick("Nothing", &pids, &names, &is_app), Found::No);
        // names are compared as plain strings, never as a pattern
        assert_eq!(pick(".*", &pids, &names, &is_app), Found::No);
    }

    #[test]
    fn name_hash_pid_reaches_that_process_if_it_really_runs_an_app_of_that_name() {
        let (pids, names, is_app) = table(&[(600, "TextEdit", true), (700, "TextEdit", true), (900, "Mail", true)]);
        assert_eq!(pick("TextEdit#700", &pids, &names, &is_app), Found::One(700));
        assert_eq!(pick("TextEdit#600", &pids, &names, &is_app), Found::One(600));
        // the pid is another app's, or nobody's: nothing is reached (never the other app, never the lowest)
        assert_eq!(pick("TextEdit#900", &pids, &names, &is_app), Found::No);
        assert_eq!(pick("TextEdit#12345", &pids, &names, &is_app), Found::No);
        // a pid of an app that runs only once works too
        assert_eq!(pick("Mail#900", &pids, &names, &is_app), Found::One(900));
        // not a selector: an ordinary name that has a `#` in it
        assert_eq!(pick("C#", &pids, &names, &is_app), Found::No);
    }

    // ---- zoom and quit_app: the cut ----
    #[test]
    fn sips_is_told_height_then_width_and_the_offset_as_y_then_x() {
        let c = deskhand_core::ZoomRect::new(10.0, 5.0, 20.0, 10.0).crop(400.0, 300.0, 800, 600).unwrap();
        assert_eq!(sips_crop_args(&c), ["-c", "20", "40", "--cropOffset", "10", "20"]);
    }

    /// A PNG of `w` x `h` pixels whose pixel (x, y) is the colour (x * 7, y * 9, 7), made by hand (stored deflate blocks).
    #[cfg(target_os = "macos")]
    fn test_png(w: u32, h: u32) -> Vec<u8> {
        fn crc(data: &[u8]) -> u32 {
            let mut c = 0xffff_ffffu32;
            for &b in data { c ^= u32::from(b); for _ in 0..8 { c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 }; } }
            !c
        }
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
            out.extend((body.len() as u32).to_be_bytes());
            let mut c = kind.to_vec();
            c.extend(body);
            out.extend(&c);
            out.extend(crc(&c).to_be_bytes());
        }
        let mut raw = vec![];
        for y in 0..h { raw.push(0); for x in 0..w { raw.extend([(x * 7) as u8, (y * 9) as u8, 7]); } }
        let (mut a, mut b) = (1u32, 0u32);
        for &v in &raw { a = (a + u32::from(v)) % 65521; b = (b + a) % 65521; }
        let mut z = vec![0x78, 0x01];
        let mut chunks = raw.chunks(60_000).peekable();
        while let Some(c) = chunks.next() {
            z.push(u8::from(chunks.peek().is_none()));
            z.extend((c.len() as u16).to_le_bytes());
            z.extend((!(c.len() as u16)).to_le_bytes());
            z.extend(c);
        }
        z.extend(((b << 16) | a).to_be_bytes());
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = vec![];
        ihdr.extend(w.to_be_bytes());
        ihdr.extend(h.to_be_bytes());
        ihdr.extend([8, 2, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &z);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    /// The colour of pixel (x, y) of a PNG, read by having `sips` write it as an uncompressed 24-bit BMP.
    #[cfg(target_os = "macos")]
    fn pixel(dir: &std::path::Path, png: &std::path::Path, x: u32, y: u32) -> (u8, u8, u8) {
        let bmp = dir.join("p.bmp");
        let ok = std::process::Command::new("sips").args(["-s", "format", "bmp"]).arg(png).arg("--out").arg(&bmp).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().unwrap().success();
        assert!(ok);
        let b = std::fs::read(&bmp).unwrap();
        let off = u32::from_le_bytes(b[10..14].try_into().unwrap()) as usize;
        let (w, h, bits) = (i32::from_le_bytes(b[18..22].try_into().unwrap()), i32::from_le_bytes(b[22..26].try_into().unwrap()), u16::from_le_bytes(b[28..30].try_into().unwrap()));
        assert!(bits == 24 || bits == 32, "{bits} bits");
        let bytes = usize::from(bits) / 8;
        let stride = (w as usize * bytes).div_ceil(4) * 4;
        let row = if h > 0 { h as usize - 1 - y as usize } else { y as usize }; // a positive height is stored bottom-up
        let at = off + row * stride + x as usize * bytes;
        (b[at + 2], b[at + 1], b[at])
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sips_cuts_exactly_the_part_asked_for_on_a_synthetic_picture() {
        let dir = std::env::temp_dir().join(format!("deskhand-crop-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.png");
        std::fs::write(&src, test_png(32, 24)).unwrap();
        assert_eq!(png_size(&std::fs::read(&src).unwrap()), Some((32, 24)), "the fixture is the size it says");
        assert_eq!(pixel(&dir, &src, 5, 4), (35, 36, 7), "and has the colours it says");
        // a window of 16x12 points photographed at 2 pixels a point; the part at (3, 1) of 5x4 points is pixels (6, 2), 10x8
        let crop = deskhand_core::ZoomRect::new(3.0, 1.0, 5.0, 4.0).crop(16.0, 12.0, 32, 24).unwrap();
        assert_eq!((crop.px, crop.py, crop.pw, crop.ph), (6, 2, 10, 8));
        let out = dir.join("cut.png");
        std::fs::copy(&src, &out).unwrap();
        let ok = std::process::Command::new("sips").args(sips_crop_args(&crop)).arg(&out).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().unwrap().success();
        assert!(ok, "sips accepted the arguments");
        assert_eq!(png_size(&std::fs::read(&out).unwrap()), Some((10, 8)), "the size of the part");
        assert_eq!(pixel(&dir, &out, 0, 0), (6 * 7, 2 * 9, 7), "its top-left pixel is the source's (6, 2)");
        assert_eq!(pixel(&dir, &out, 9, 7), (15 * 7, 9 * 9, 7), "its bottom-right pixel is the source's (15, 9)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- zoom and quit_app: who may not be quit ----
    #[cfg(target_os = "macos")]
    #[test]
    fn the_kernel_gives_the_parent_the_way_std_does() {
        let me = std::process::id() as i32;
        assert_eq!(ppid_of(me), Some(std::os::unix::process::parent_id() as i32));
        assert_eq!(ppid_of(-5), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_chain_starts_with_this_process_and_climbs_to_its_parent() {
        let chain = own_chain(&[]);
        assert_eq!(chain[0].pid, std::process::id() as i32);
        assert!(chain[0].exe.contains("deskhand") || !chain[0].exe.is_empty(), "this process's own path is known");
        assert_eq!(chain.get(1).map(|p| p.pid), Some(std::os::unix::process::parent_id() as i32));
        assert!(chain.len() <= 64);
        // this very process is never quit, whatever name it is asked for under
        let name = exe_name(std::process::id() as i32).unwrap();
        assert!(quit_refusal_of(&name, &[]).is_some_and(|w| w.contains("own process")), "{name}");
        // and this process is not gone, as itself
        let id = ProcIdent::of(std::process::id() as i32).unwrap();
        assert!(!is_gone(&probe_pid(id.pid), &id));
    }

    // ---- zoom and quit_app: review fixes ----
    fn ident(exe: &str, start: (u64, u64)) -> ProcIdent { ProcIdent { pid: 7, exe: exe.into(), start } }

    #[test]
    fn a_process_is_gone_only_when_it_is_known_to_be_gone_and_that_is_judged_by_its_start_time_not_its_path() {
        let id = ident("/A.app/Contents/MacOS/A", (100, 5));
        let here = |start| Seen::Present { start };
        assert!(is_gone(&Seen::Absent, &id), "the kernel says no such process");
        assert!(!is_gone(&Seen::Unreadable, &id), "a look that fails for another reason is not an exit");
        assert!(!is_gone(&here(Some((100, 5))), &id), "the same process");
        assert!(is_gone(&here(Some((200, 1))), &id), "another process under the same pid (a program started again, or another program): the one asked is gone");
        assert!(is_gone(&here(Some((100, 6))), &id), "a microsecond apart is another process");
        assert!(!is_gone(&here(None), &id), "no start time to read: nothing to tell it apart by, so not an exit");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_real_process_is_seen_running_then_gone_and_a_pid_that_never_was_is_absent() {
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id() as i32;
        let id = ProcIdent::of(pid).expect("a running process has a path and a start time");
        assert!(id.exe.ends_with("sleep"));
        assert!(!is_gone(&probe_pid(pid), &id));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(is_gone(&probe_pid(pid), &id), "reaped: no such process");
        assert!(matches!(probe_pid(i32::MAX - 3), Seen::Absent), "ESRCH is absent");
        assert!(ProcIdent::of(i32::MAX - 3).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_request_the_system_would_not_take_is_refused_at_once() {
        assert_eq!(terminate_result(cocoa::Terminate::Asked(true)), Ok(()));
        assert_eq!(terminate_result(cocoa::Terminate::Asked(false)), Err(ErrorCode::Conflict), "no 5 s wait for a request nobody took");
        assert_eq!(terminate_result(cocoa::Terminate::NotAnApp), Err(ErrorCode::NotFound));
        assert_eq!(terminate_result(cocoa::Terminate::NotRegular), Err(ErrorCode::Unsupported));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_system_component_is_found_by_its_bundle_id_not_only_by_its_name() {
        // read-only: asks Launch Services which application owns Finder's process (Finder always runs)
        let pid = pid_of("Finder").expect("Finder runs");
        assert_eq!(cocoa::bundle_id(pid).as_deref(), Some("com.apple.finder"));
        assert!(judge_quit(pid, &[]).is_some_and(|w| w.starts_with("protected_app:")));
        assert_eq!(cocoa::bundle_id(std::process::id() as i32), None, "this process is not an application");
        // the process name alone is enough too (`loginwindow` and `Dock` are not reached by `running_pid` under another name)
        assert!(judge_quit(pid_of("Dock").expect("the Dock runs"), &[]).is_some_and(|w| w.starts_with("protected_app:")));
    }

    #[test]
    fn the_bundle_id_the_bundle_and_the_process_name_each_name_a_system_component() {
        let hard = |b: Option<&str>, exe: &str| { let n = judged_names(b.map(String::from), Some(exe)); deskhand_core::quit::hard_denied(&n.iter().map(String::as_str).collect::<Vec<_>>()) };
        assert!(hard(Some("com.apple.finder"), "/x/Weird.app/Contents/MacOS/Weird"), "by identifier alone");
        assert!(hard(None, "/System/Library/CoreServices/Finder.app/Contents/MacOS/Weird"), "by the bundle around it");
        assert!(hard(None, "/usr/libexec/Dock"), "by the process name alone");
        assert!(!hard(Some("com.apple.TextEdit"), "/System/Applications/TextEdit.app/Contents/MacOS/TextEdit"));
        assert!(!hard(None, "/usr/bin/vim"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_judgement_is_of_the_process_it_is_given_and_includes_the_hosts() {
        let me = std::process::id() as i32;
        assert!(judge_quit(me, &[]).is_some_and(|w| w.contains("own process")));
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let other = child.id() as i32;
        assert_eq!(judge_quit(other, &[]), None, "an unrelated process is not protected");
        assert!(judge_quit(other, &[child.id()]).is_some(), "but is when it is a host's own process");
        let _ = child.kill();
        let _ = child.wait();
    }

    /// What the copy of this test program that `victim` runs does: stay alive for a while (it is never run in a normal pass).
    #[test]
    #[ignore = "run only as the victim of another test"]
    fn victim_sleeper() { std::thread::sleep(std::time::Duration::from_secs(60)); }

    /// A copy of this test program under a name nothing else has, run as a child that only sleeps: a process that
    /// `running_pid` finds by name. (A copy of a system binary is killed on sight by the code-signing checks.)
    #[cfg(target_os = "macos")]
    fn victim() -> (std::process::Child, String, std::path::PathBuf) {
        let name = format!("dh-victim-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let dir = std::env::temp_dir().join(&name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), dir.join(&name)).unwrap();
        let child = std::process::Command::new(dir.join(&name)).args(["--ignored", "--exact", "tests::victim_sleeper", "--test-threads=1"])
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().expect("a copy of the test program runs");
        // a process that was only just started is not settled: wait until two looks 40 ms apart agree on what it is
        let pid = child.id() as i32;
        for _ in 0..100 {
            let first = ProcIdent::of(pid);
            std::thread::sleep(std::time::Duration::from_millis(40));
            if running_pid(&name) == Some(pid) && first.is_some() && first == ProcIdent::of(pid) { break; }
        }
        (child, name, dir)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_process_that_was_judged_is_the_one_that_is_asked_and_the_session_chain_is_in_the_judgement() {
        let (mut child, name, dir) = victim();
        let pid = child.id() as i32;
        // resolved once, judged with the session's chain: an app that runs the client is refused, an unrelated one is judged
        assert_eq!(prepare_quit(&name, &[child.id()]).unwrap_err(), ErrorCode::PolicyBlocked);
        let id = prepare_quit(&name, &[]).expect("an unrelated process may be quit");
        assert_eq!(id.pid, pid);
        // immediately before the request it is looked at again: a different identity at that pid is refused untouched...
        let mut other = id.clone();
        other.start = (1, 1);
        assert_eq!(terminate_checked(&other).unwrap_err(), ErrorCode::Conflict);
        let mut other = id.clone();
        other.exe = "/some/other/program".into();
        assert_eq!(terminate_checked(&other).unwrap_err(), ErrorCode::Conflict);
        // ...and the right one reaches the system, which declines it (a bare process is not an application) and kills nothing
        assert_eq!(terminate_checked(&id).unwrap_err(), ErrorCode::NotFound);
        assert!(child.try_wait().unwrap().is_none(), "nothing was killed");
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_private_temp_folder_is_for_its_owner_alone_and_never_reused() {
        use std::os::unix::fs::PermissionsExt;
        let a = private_temp_dir("deskhand-test").unwrap();
        let b = private_temp_dir("deskhand-test").unwrap();
        assert_ne!(a, b);
        assert_eq!(std::fs::metadata(&a).unwrap().permissions().mode() & 0o777, 0o700);
        // a folder that is already there (planted under a guessed name) is refused, not used
        assert!(std::fs::DirBuilder::new().create(&a).is_err());
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn a_window_that_moved_or_resized_while_it_was_photographed_is_not_trusted() {
        let w = |x, y, wd, h| Win { id: 4, layer: 0, x, y, w: wd, h, title: String::new() };
        let before = w(10.0, 20.0, 400.0, 300.0);
        assert!(geometry_unchanged(&before, &w(10.0, 20.0, 400.0, 300.0)));
        assert!(geometry_unchanged(&before, &w(10.4, 19.6, 400.9, 299.1)), "within a point");
        for (why, after) in [("moved", w(40.0, 20.0, 400.0, 300.0)), ("resized wider", w(10.0, 20.0, 420.0, 300.0)), ("resized shorter", w(10.0, 20.0, 400.0, 250.0)), ("moved down", w(10.0, 90.0, 400.0, 300.0))] {
            assert!(!geometry_unchanged(&before, &after), "{why}");
        }
    }

    #[test]
    fn a_name_that_forges_an_entry_is_dropped_and_what_survives_agrees_with_the_process_table() {
        // an app whose name carries a line break and a whole fake entry for Finder with another pid
        let hostile = concat!(
            " 1) \"Evil\" ASN:0x0-0x1: \n    bundleID=\"com.evil\"\n    pid = 900 token=[x] type=\"Foreground\" flavor=3\n",
            " 2) \"X\" ASN:0x0-0x2: \n 3) \"Finder\" ASN:0x0-0x3: \n    bundleID=\"com.apple.finder\"\n    pid = 1 token=[x] type=\"Foreground\" flavor=3\n",
            " 4) \"Real\" ASN:0x0-0x4: \n    bundleID=\"com.real\"\n    pid = 500 token=[x] type=\"Foreground\" flavor=3\n",
        );
        let entries = parse_foreground_entries(hostile);
        assert!(entries.iter().any(|e| e.name == "Finder" && e.pid == Some(1)), "the parser sees what the text says: {entries:?}");
        // Finder is really pid 320, so the forged one (pid 1) is not listed; the others are, with the pid of their own entry
        let pids = |n: &str| match n { "Evil" => vec![900], "Finder" => vec![320], "Real" => vec![500], _ => vec![] };
        let infos = app_infos_from(hostile, pids, real_exes, None, None);
        assert_eq!(infos.iter().map(|i| (i.name.as_str(), i.pid)).collect::<Vec<_>>(), [("Evil", Some(900)), ("Real", Some(500))]);
        // a name with a control character is not an app name at all
        for bad in ["A\nB", "A\u{1b}B", "A\0B", "A\u{7f}"] {
            let list = format!(" 1) \"{bad}\" ASN:0x0-0x1: \n    bundleID=\"com.x\"\n    pid = 5 token=[x] type=\"Foreground\" flavor=3\n");
            assert!(parse_foreground_entries(&list).iter().all(|e| !e.name.chars().any(char::is_control)), "{bad:?}");
            assert!(app_infos_from(&list, |_| vec![5], real_exes, None, None).is_empty(), "{bad:?}");
        }
        // the name that closes its own quote and continues the header line
        let tricky = " 1) \"X\" ASN:0x0-0x9: \" ASN:0x0-0x1: \n    bundleID=\"com.x\"\n    pid = 5 token=[x] type=\"Foreground\" flavor=3\n";
        assert_eq!(app_infos_from(tricky, |n| if n == "X" { vec![5] } else { vec![] }, real_exes, None, None).iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["X"]);
    }

    #[test]
    fn an_entry_is_listed_only_if_its_own_paths_are_what_the_process_table_says_that_pid_runs() {
        let entry = |name: &str, id: &str, bundle: Option<&str>, exe: Option<&str>, pid: i32| {
            let mut t = format!(" 1) \"{name}\" ASN:0x0-0x1: \n    bundleID=\"{id}\"\n");
            if let Some(b) = bundle { t.push_str(&format!("    bundle path=\"{b}\"\n")); }
            if let Some(e) = exe { t.push_str(&format!("    executable path=\"{e}\"\n")); }
            t.push_str(&format!("    pid = {pid} token=[x] type=\"Foreground\" flavor=3\n"));
            t
        };
        let finder = "/System/Library/CoreServices/Finder.app";
        let fexe = "/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder";
        let listed = |t: &str| app_infos_from(t, |n| if n == "Finder" { vec![320] } else { vec![] }, real_exes, None, None).into_iter().map(|i| (i.name, i.bundle_id)).collect::<Vec<_>>();
        // all three agree: listed, with the bundle id
        assert_eq!(listed(&entry("Finder", "com.apple.finder", Some(finder), Some(fexe), 320)), [("Finder".to_string(), Some("com.apple.finder".to_string()))]);
        // the right name and pid, but paths of another app (a forged entry for a real pid): dropped
        assert!(listed(&entry("Finder", "com.apple.finder", Some("/Evil.app"), Some("/Evil.app/Contents/MacOS/Evil"), 320)).is_empty(), "both paths wrong");
        assert!(listed(&entry("Finder", "com.apple.finder", Some(finder), Some("/Evil.app/Contents/MacOS/Evil"), 320)).is_empty(), "the executable is not the process's");
        assert!(listed(&entry("Finder", "com.apple.finder", Some("/Evil.app"), Some(fexe), 320)).is_empty(), "the bundle is not around the process's executable");
        assert!(listed(&entry("Finder", "com.apple.finder", Some("/System/Library/CoreServices/Fin"), Some(fexe), 320)).is_empty(), "a path prefix is not a bundle");
        // a process that is not there is nothing to agree with
        assert!(app_infos_from(&entry("Finder", "x", Some(finder), Some(fexe), 321), |_| vec![321], real_exes, None, None).is_empty());
        // no path lines: still listed by name and pid, but the identifier is not shown, as nothing vouches for it
        assert_eq!(listed(&entry("Finder", "com.apple.finder", None, None, 320)), [("Finder".to_string(), None)]);
        assert_eq!(listed(&entry("Finder", "com.apple.finder", Some(finder), None, 320)), [("Finder".to_string(), Some("com.apple.finder".to_string()))]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_process_the_system_holds_responsible_is_in_the_chain_when_it_can_say() {
        let me = std::process::id() as i32;
        assert_eq!(responsible_pid(-5), None);
        assert_eq!(responsible_pid(i32::MAX - 3), None);
        match responsible_pid(me) {
            // `None`: this system does not say (or this process is its own responsible one): nothing to add, and no failure
            None => {}
            Some(r) => {
                assert!(r > 0 && r != me);
                let chain = own_chain(&[]);
                assert!(chain.iter().any(|p| p.pid == r), "responsible {r} is in {:?}", chain.iter().map(|p| p.pid).collect::<Vec<_>>());
                // so is everything above it, and nothing twice
                let mut pids: Vec<_> = chain.iter().map(|p| p.pid).collect();
                pids.sort_unstable();
                pids.dedup();
                assert_eq!(pids.len(), chain.len());
            }
        }
        // with answers of our own: a process the system says is responsible joins the chain, with what is above it, for this
        // process and for a client's; where the system says nothing, nothing is added
        let mut unrelated = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let mut client = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let (u, c) = (unrelated.id() as i32, client.id() as i32);
        let plain = chain_with(&[client.id()], |_| None);
        assert!(!plain.iter().any(|p| p.pid == u) && plain.iter().any(|p| p.pid == c));
        let mine = std::process::id() as i32;
        let with = chain_with(&[client.id()], |p| if p == mine { Some(u) } else { None });
        assert!(with.iter().any(|p| p.pid == u), "this process's responsible process is protected");
        let for_client = chain_with(&[client.id()], |p| if p == c { Some(u) } else { None });
        assert!(for_client.iter().any(|p| p.pid == u), "so is the client's");
        assert!(for_client.iter().filter(|p| p.pid == u).count() == 1);
        for x in [&mut unrelated, &mut client] { let _ = x.kill(); let _ = x.wait(); }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_client_that_says_which_process_it_is_adds_the_processes_above_it_to_those_never_quit() {
        // a process that is not above this one (a daemon's client is not): its pid, and what is above it, join the chain
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let child_pid = child.id() as i32;
        let chain = own_chain(&[child.id()]);
        assert_eq!(chain[0].pid, std::process::id() as i32, "this process stays first");
        assert!(chain.iter().any(|p| p.pid == child_pid), "the client's own process: {chain:?}");
        assert!(chain.iter().filter(|p| p.pid == std::process::id() as i32).count() == 1, "each process once");
        // so the app the child runs inside is protected, and a name that no process has is not
        assert!(deskhand_core::quit::protected(child_pid, None, &chain).is_some());
        // a pid that is not a process id adds nothing
        for bad in [0u32, u32::MAX, i32::MAX as u32 + 1] { assert_eq!(own_chain(&[bad]).len(), own_chain(&[]).len(), "{bad:?}"); }
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_name_that_is_not_an_app_is_never_asked_to_quit() {
        assert_eq!(quit_app("-a", &[]).unwrap_err(), ErrorCode::InvalidInput);
        // the platform's own check, behind the engine's: this very process is refused before anything is asked of it
        // (without the check the answer would be `not_found`, as it is not an application)
        let me = exe_name(std::process::id() as i32).unwrap();
        assert_eq!(quit_app(&me, &[]).unwrap_err(), ErrorCode::PolicyBlocked, "{me}");
        assert_eq!(quit_app("no such app 7f3a", &[]).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(quit_app("../x", &[]).unwrap_err(), ErrorCode::InvalidInput);
    }
}
