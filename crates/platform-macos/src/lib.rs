//! macOS Accessibility backend. Written from Apple's public AX docs.
//! Element ids are child-index paths from the app root, e.g. "0.2.1".
use deskhand_core::{Action, Check, ErrorCode, Node, Outcome, Platform};
#[cfg(target_os = "macos")]
use deskhand_core::{child_id, parse_path, snippet, ElementId};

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
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXUIElementCreateApplication(pid: c_int) -> Ref;
        fn AXUIElementCopyAttributeValue(el: Ref, attr: Ref, out: *mut Ref) -> i32;
        fn AXUIElementSetAttributeValue(el: Ref, attr: Ref, val: Ref) -> i32;
        fn AXUIElementPerformAction(el: Ref, action: Ref) -> i32;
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
