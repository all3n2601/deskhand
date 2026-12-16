//! macOS Accessibility backend. Written from Apple's public AX docs.
//! Element ids are child-index paths from the app root, e.g. "0.2.1".
use deskhand_core::{Action, Check, ErrorCode, Node, Outcome, Platform};
#[cfg(target_os = "macos")]
use deskhand_core::{child_id, parse_path, snippet, ElementId, Event, EventKind, EventSink, Subscription};

/// Safety valve: stop walking after this many nodes (huge web views).
#[cfg(target_os = "macos")]
const MAX_NODES: usize = 2000;
#[cfg(target_os = "macos")]
const MAX_DEPTH: usize = 8;

pub struct MacPlatform;

#[cfg(target_os = "macos")]
mod ax {
    use core_foundation::array::CFArray;
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::string::CFString;
    use std::ffi::c_void;
    use std::os::raw::c_int;

    type Ref = *const c_void;
    pub type ObserverCallback = extern "C" fn(observer: Ref, element: Ref, notification: Ref, refcon: *mut c_void);
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXUIElementCreateApplication(pid: c_int) -> Ref;
        fn AXUIElementCopyAttributeValue(el: Ref, attr: Ref, out: *mut Ref) -> i32;
        fn AXUIElementSetAttributeValue(el: Ref, attr: Ref, val: Ref) -> i32;
        fn AXUIElementPerformAction(el: Ref, action: Ref) -> i32;
        fn AXObserverCreate(pid: c_int, cb: ObserverCallback, out: *mut Ref) -> i32;
        fn AXObserverAddNotification(observer: Ref, el: Ref, notification: Ref, refcon: *mut c_void) -> i32;
        fn AXObserverGetRunLoopSource(observer: Ref) -> Ref;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
    }

    pub fn trusted() -> bool { unsafe { AXIsProcessTrusted() } }
    pub fn screen_recording() -> bool { unsafe { CGPreflightScreenCaptureAccess() } }

    pub fn app_root(pid: i32) -> Option<CFType> {
        let r = unsafe { AXUIElementCreateApplication(pid) };
        if r.is_null() { None } else { Some(unsafe { CFType::wrap_under_create_rule(r) }) }
    }

    pub fn attr(el: &CFType, name: &str) -> Option<CFType> {
        let key = CFString::new(name);
        let mut out: Ref = std::ptr::null();
        let err = unsafe {
            AXUIElementCopyAttributeValue(el.as_CFTypeRef(), key.as_CFTypeRef(), &mut out)
        };
        if err != 0 || out.is_null() { None } else { Some(unsafe { CFType::wrap_under_create_rule(out) }) }
    }

    pub fn string_attr(el: &CFType, name: &str) -> Option<String> {
        attr(el, name)?.downcast_into::<CFString>().map(|s| s.to_string())
    }

    pub fn children(el: &CFType) -> Vec<CFType> {
        let Some(a) = attr(el, "AXChildren").and_then(|v| v.downcast_into::<CFArray>()) else {
            return vec![];
        };
        (0..a.len())
            .filter_map(|i| a.get(i).map(|p| unsafe { CFType::wrap_under_get_rule(*p) }))
            .collect()
    }

    pub fn press(el: &CFType) -> bool {
        let act = CFString::new("AXPress");
        unsafe { AXUIElementPerformAction(el.as_CFTypeRef(), act.as_CFTypeRef()) == 0 }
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

    pub fn set_string(el: &CFType, name: &str, v: &str) -> bool {
        let key = CFString::new(name);
        let val = CFString::new(v);
        unsafe { AXUIElementSetAttributeValue(el.as_CFTypeRef(), key.as_CFTypeRef(), val.as_CFTypeRef()) == 0 }
    }
}

/// Parse `lsappinfo info -only name <asn>` output, e.g. `"Hearth" ASN:0x0-0x3f4df4a: (in front)`,
/// into `Hearth [ASN:0x0-0x3f4df4a:]`. The ASN is the identity (it is what makes two
/// readings comparable); the name is for humans and may be `?`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_front(asn: &str, info: &str) -> Option<String> {
    let asn = asn.trim();
    if !asn.starts_with("ASN:") { return None; }
    let name = info.trim_start().strip_prefix('"').and_then(|r| r.split_once('"')).map(|(n, _)| n).unwrap_or("?");
    Some(format!("{name} [{asn}]"))
}

#[cfg(target_os = "macos")]
fn frontmost_app() -> Option<String> {
    let run = |args: &[&str]| {
        let o = std::process::Command::new("lsappinfo").args(args).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let asn = run(&["front"])?;
    let info = run(&["info", "-only", "name", asn.trim()]).unwrap_or_default();
    parse_front(&asn, &info)
}

/// Foreground app names from `lsappinfo list`: entries look like
/// ` 3) "Finder" ASN:0x0-0x1001:` and carry `type="Foreground"` on a later line of the same entry.
/// Background-only agents and UI-element helpers are not apps an agent can usefully read.
fn parse_foreground_apps(list: &str) -> Vec<String> {
    let mut out = vec![];
    let mut current: Option<String> = None;
    for line in list.lines() {
        let t = line.trim_start();
        let head = t.split_once(") \"").filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if let Some((_, rest)) = head {
            current = rest.split_once("\" ASN:").map(|(name, _)| name.to_string());
        } else if t.contains("type=\"Foreground\"") {
            if let Some(n) = current.take() { out.push(n); }
        }
    }
    out
}

/// Names that are both foreground apps and exactly resolvable by `tree` (the process name can differ
/// from the display name, e.g. for some Electron apps; those are left out rather than listed wrongly).
fn list_apps(lsappinfo_list: &str, ps_output: &str) -> Vec<String> {
    let mut names: Vec<String> = parse_foreground_apps(lsappinfo_list).into_iter().filter(|n| find_pid(ps_output, n).is_some()).collect();
    names.sort();
    names.dedup();
    names
}

/// Find a process by exact executable name in `ps -axco pid=,comm=` output.
/// Names are compared as plain strings (never a regex or an option), so the
/// name that `Policy` checked is the same name that gets resolved.
///
/// `ps -c` prints the executable name untruncated on current macOS (checked on
/// 27.2.1: names up to 56 chars). If a system ever truncated to 16 chars, a
/// full-length name would simply not match (fail closed, `not_found`); the only
/// risk would be a caller requesting the truncated form while the policy lists
/// the full form, so re-check this assumption on older macOS before supporting it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn find_pid(ps_output: &str, app: &str) -> Option<i32> {
    ps_output.lines().find_map(|line| {
        let line = line.trim_start();
        let (pid, name) = line.split_once(char::is_whitespace)?;
        if name.trim_start() == app { pid.parse().ok() } else { None }
    })
}

#[cfg(target_os = "macos")]
fn pid_of(app: &str) -> Option<i32> {
    let out = std::process::Command::new("ps").args(["-axco", "pid=,comm="]).output().ok()?;
    if !out.status.success() { return None; }
    find_pid(&String::from_utf8_lossy(&out.stdout), app)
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
    let mut idx = vec![];
    let mut cur = el.clone();
    for _ in 0..=MAX_DEPTH {
        let parent = ax::attr(&cur, "AXParent")?;
        let i = ax::children(&parent).iter().position(|c| *c == cur)?;
        idx.push(i);
        let at_root = ax::string_attr(&parent, "AXRole").as_deref() == Some("AXApplication");
        cur = parent;
        if at_root {
            idx.reverse();
            return Some(idx.iter().fold(String::new(), |p, &i| child_id(&p, i)));
        }
    }
    None
}

#[cfg(target_os = "macos")]
struct ObserverCtx {
    app: String,
    sink: EventSink,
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
        if kind != EventKind::ElementDestroyed {
            ev.id = element_path(&el);
            ev.role = ax::string_attr(&el, "AXRole");
            ev.title = ax::string_attr(&el, "AXTitle").filter(|t| !t.is_empty());
            if kind == EventKind::ValueChanged {
                ev.value = ax::string_attr(&el, "AXValue").map(|v| snippet(&v, 80));
            }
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

#[cfg(target_os = "macos")]
impl Platform for MacPlatform {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        fn walk(el: &core_foundation::base::CFType, id: String, depth: usize, budget: &mut usize) -> Node {
            *budget = budget.saturating_sub(1);
            let mut node = Node::new(id.clone(), ax::string_attr(el, "AXRole").unwrap_or_default());
            node.title = ax::string_attr(el, "AXTitle").unwrap_or_default();
            node.value = ax::string_attr(el, "AXValue");
            if depth < MAX_DEPTH {
                for (i, c) in ax::children(el).iter().enumerate() {
                    if *budget == 0 { break; }
                    node.children.push(walk(c, child_id(&id, i), depth + 1, budget));
                }
            }
            node
        }
        let root = resolve(app, &[])?;
        let mut budget = MAX_NODES;
        Ok(walk(&root, String::new(), 0, &mut budget))
    }

    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        match action {
            Action::Click(ElementId(id)) => {
                let el = resolve(app, &parse_path(id).ok_or(ErrorCode::InvalidInput)?)?;
                if ax::press(&el) {
                    // AXPress reports acceptance only; there is no generic read-back of its effect.
                    Ok(Outcome::new(format!("pressed {id}; effect not read back"), false))
                } else {
                    Err(ErrorCode::Unsupported)
                }
            }
            Action::AppendText(ElementId(id), text) => {
                let el = resolve(app, &parse_path(id).ok_or(ErrorCode::InvalidInput)?)?;
                let old = ax::string_attr(&el, "AXValue").unwrap_or_default();
                let want = format!("{old}{text}");
                if !ax::set_string(&el, "AXValue", &want) { return Err(ErrorCode::Unsupported); }
                match ax::string_attr(&el, "AXValue") {
                    Some(v) if v == want => Ok(Outcome::new(format!("appended to {id}; verified"), true)
                        .with_diff(snippet(&old, 200), snippet(&v, 200))),
                    _ => Err(ErrorCode::VerifyFailed),
                }
            }
        }
    }

    fn subscribe(&self, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> {
        if !ax::trusted() { return Err(ErrorCode::PermissionDenied); }
        let pid = pid_of(app).ok_or(ErrorCode::NotFound)?;
        let ctx = Box::into_raw(Box::new(ObserverCtx { app: app.to_string(), sink })) as usize;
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
            Err(_) => Err(ErrorCode::Unavailable), // thread never reported; leak ctx rather than risk a use-after-free
        }
    }

    fn apps(&self) -> Result<Vec<String>, ErrorCode> {
        let run = |cmd: &str, args: &[&str]| {
            let o = std::process::Command::new(cmd).args(args).output().ok()?;
            o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
        };
        let list = run("lsappinfo", &["list"]).ok_or(ErrorCode::Unavailable)?;
        let ps = run("ps", &["-axco", "pid=,comm="]).ok_or(ErrorCode::Unavailable)?;
        Ok(list_apps(&list, &ps))
    }

    fn frontmost(&self) -> Option<String> { frontmost_app() }

    fn diagnostics(&self) -> Vec<Check> {
        let ax_ok = ax::trusted();
        let sr_ok = ax::screen_recording();
        let lookup = pid_of("Finder").is_some();
        let front = frontmost_app();
        vec![
            Check::new("accessibility", ax_ok,
                if ax_ok { "granted".into() } else {
                    "not granted: System Settings > Privacy & Security > Accessibility, add the app running deskhand".to_string()
                }),
            Check::new("screen recording", sr_ok,
                if sr_ok { "granted".into() } else {
                    "not granted (only needed for screenshots, which arrive later): System Settings > Privacy & Security > Screen Recording".to_string()
                }),
            Check::new("focus detection", front.is_some(),
                match &front {
                    Some(name) => format!("frontmost app is {name:?}"),
                    None => "could not read the frontmost app via lsappinfo; focus-steal counts would be blind".to_string(),
                }),
            Check::new("process lookup (ps)", lookup,
                if lookup { "ok".into() } else { "could not find Finder via ps".to_string() }),
        ]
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

    const PS: &str = "    1 launchd\n  412 Mail\n  977 Google Chrome\n 1203 -f\n";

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
        assert_eq!(list_apps(list, PS), ["Google Chrome", "Mail"]);
    }

    #[test]
    fn find_pid_is_an_exact_match_not_a_pattern() {
        assert_eq!(find_pid(PS, "Mail"), Some(412));
        assert_eq!(find_pid(PS, "Google Chrome"), Some(977));
        assert_eq!(find_pid(PS, "Mai."), None); // regex dot must not match
        assert_eq!(find_pid(PS, "Mai"), None); // no prefix match
        assert_eq!(find_pid(PS, ".*"), None);
        assert_eq!(find_pid(PS, "mail"), None); // case-sensitive, like Policy
        assert_eq!(find_pid(PS, "-f"), Some(1203)); // an option-looking name is just a name
    }

    #[test]
    fn parse_front_uses_the_asn_as_identity() {
        let info = "\"Hearth\" ASN:0x0-0x3f4df4a: (in front) \n    bundleID=[ NULL ]\n";
        assert_eq!(parse_front("ASN:0x0-0x3f4df4a:\n", info).as_deref(), Some("Hearth [ASN:0x0-0x3f4df4a:]"));
        assert_eq!(parse_front("ASN:0x0-0x1:", "").as_deref(), Some("? [ASN:0x0-0x1:]"));
        assert_eq!(parse_front("", "x"), None);
        assert_eq!(parse_front("garbage", "x"), None);
    }

    #[test]
    fn unknown_app_is_an_error() {
        assert!(MacPlatform.tree("NoSuchApp").is_err());
    }

    #[test]
    fn diagnostics_always_reports() {
        assert!(!MacPlatform.diagnostics().is_empty());
    }
}
