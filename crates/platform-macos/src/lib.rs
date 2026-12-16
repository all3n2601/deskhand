//! macOS Accessibility backend. Written from Apple's public AX docs.
//! Element ids are child-index paths from the app root, e.g. "0.2.1".
use deskhand_core::{Action, ElementId, ErrorCode, Platform};

/// Parse "0.2.1" into [0,2,1]. Empty string = the app root.
pub fn parse_path(id: &str) -> Option<Vec<usize>> {
    if id.is_empty() { return Some(vec![]); }
    id.split('.').map(|p| p.parse().ok()).collect()
}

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

    pub fn trusted() -> bool { unsafe { AXIsProcessTrusted() } }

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

#[cfg(target_os = "macos")]
fn pid_of(app: &str) -> Option<i32> {
    let out = std::process::Command::new("pgrep").args(["-x", app]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().next()?.trim().parse().ok()
}

#[cfg(target_os = "macos")]
fn resolve(app: &str, path: &[usize]) -> Result<core_foundation::base::CFType, ErrorCode> {
    if !ax::trusted() { return Err(ErrorCode::ForegroundRequired); } // ponytail: needs own code for "no permission"
    let mut el = ax::app_root(pid_of(app).ok_or(ErrorCode::NotFound)?).ok_or(ErrorCode::NotFound)?;
    for &i in path {
        el = ax::children(&el).into_iter().nth(i).ok_or(ErrorCode::NotFound)?;
    }
    Ok(el)
}

#[cfg(target_os = "macos")]
impl Platform for MacPlatform {
    fn tree(&self, app: &str) -> Result<String, ErrorCode> {
        fn walk(el: &core_foundation::base::CFType, path: String, depth: usize, out: &mut String) {
            if depth > 8 { return; }
            let role = ax::string_attr(el, "AXRole").unwrap_or_default();
            let title = ax::string_attr(el, "AXTitle").unwrap_or_default();
            out.push_str(&format!("{}[{}] {} {:?}\n", "  ".repeat(depth), path, role, title));
            for (i, c) in ax::children(el).iter().enumerate() {
                let p = if path.is_empty() { i.to_string() } else { format!("{path}.{i}") };
                walk(c, p, depth + 1, out);
            }
        }
        let root = resolve(app, &[])?;
        let mut out = String::new();
        walk(&root, String::new(), 0, &mut out);
        Ok(out)
    }

    fn act(&self, app: &str, action: &Action) -> Result<String, ErrorCode> {
        match action {
            Action::Click(ElementId(id)) => {
                let el = resolve(app, &parse_path(id).ok_or(ErrorCode::NotFound)?)?;
                if ax::press(&el) { Ok(format!("pressed {id}")) } else { Err(ErrorCode::Unsupported) }
            }
            Action::AppendText(ElementId(id), text) => {
                let el = resolve(app, &parse_path(id).ok_or(ErrorCode::NotFound)?)?;
                let old = ax::string_attr(&el, "AXValue").unwrap_or_default();
                let want = format!("{old}{text}");
                if !ax::set_string(&el, "AXValue", &want) { return Err(ErrorCode::Unsupported); }
                // verified: read back
                match ax::string_attr(&el, "AXValue") {
                    Some(v) if v == want => Ok(format!("appended to {id}; verified")),
                    _ => Err(ErrorCode::Unsupported),
                }
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
impl Platform for MacPlatform {
    fn tree(&self, _: &str) -> Result<String, ErrorCode> { Err(ErrorCode::Unsupported) }
    fn act(&self, _: &str, _: &Action) -> Result<String, ErrorCode> { Err(ErrorCode::Unsupported) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths() {
        assert_eq!(parse_path(""), Some(vec![]));
        assert_eq!(parse_path("0.2.1"), Some(vec![0, 2, 1]));
        assert_eq!(parse_path("a.1"), None);
    }
    #[test]
    fn non_mac_is_unsupported_or_not_found() {
        let r = MacPlatform.tree("NoSuchApp");
        assert!(r.is_err());
    }
}
