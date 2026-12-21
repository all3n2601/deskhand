//! Native Open panels: find the ones that belong to an app, and choose a file in one (or cancel it) through the controls the panel shows.
//!
//! Only a panel reached through the requested app's own accessibility tree is touched; a panel of an unrelated process is never adopted by
//! guessing. A file is chosen only when the panel shows the file's exact URL as selected, and the Open button is pressed only after that.
//! Nothing here judges *which* file may go (the engine did, with `Platform::judge_file`) or whether the app may be used (the engine did).
//! English control names ("Cancel", "Open", "Choose", "Select", "Go") are the only ones understood.
use deskhand_core::ErrorCode;

/// How long a picker id is good for.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const LEASE_SECS: u64 = 120;

/// What an element of a window says about whether the window is an Open panel. An "Open" button alone is never enough to call an
/// arbitrary dialog a file picker.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct Signals<'a> {
    pub role: &'a str,
    pub identifier: &'a str,
    pub buttons: &'a [String],
    pub has_file_browser: bool,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn is_open_panel(s: &Signals) -> bool {
    let has = |name: &str| s.buttons.iter().any(|b| b.trim().eq_ignore_ascii_case(name));
    matches!(s.role, "AXSheet" | "AXDialog" | "AXWindow")
        && has("cancel")
        && !has("save")
        && (has("open") || has("choose") || has("select"))
        && (s.identifier.to_ascii_lowercase().contains("openpanel") || s.has_file_browser)
}

/// What to do about the number of panels found: none is `not_found`, more than one is a `conflict` (scope to one window).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn selection_error(count: usize) -> Option<ErrorCode> {
    match count { 0 => Some(ErrorCode::NotFound), 1 => None, _ => Some(ErrorCode::Conflict) }
}

/// Whether `raw` (what the panel reports for a row: a `file://` URL, or its text) names exactly the file `expected` (a canonical path).
/// A file name alone is never a match: the same name lives in many folders.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn file_url_matches(raw: &str, expected: &str) -> bool {
    let Some(rest) = raw.strip_prefix("file://") else { return false };
    // `file://localhost/path` and `file:///path`
    let path = match rest.find('/') { Some(i) if rest[..i].is_empty() || rest[..i].eq_ignore_ascii_case("localhost") => &rest[i..], _ => return false };
    let path = path.split(['?', '#']).next().unwrap_or("");
    let mut bytes = Vec::with_capacity(path.len());
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let Some(v) = path.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) else { return false };
            if v == 0 { return false; }
            bytes.push(v);
            i += 3;
        } else { bytes.push(b[i]); i += 1; }
    }
    let Ok(decoded) = String::from_utf8(bytes) else { return false };
    // exactly the judged place: a link that leads there is not the same thing, it could be pointed elsewhere before Open is pressed
    decoded == expected
}

/// The origin (`scheme://host[:port]`, lower case) of an http(s) address, or nothing for any other kind of address.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn origin_of(url: &str) -> Option<String> {
    let u = url.trim();
    let (scheme, rest) = u.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" { return None; }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') { return None; }
    Some(format!("{scheme}://{}", authority.to_ascii_lowercase()))
}

/// What the web pages in a panel's window say about where a file would go: one origin (the page), none at all (a native panel), or
/// something that cannot be judged: a page whose address was not readable, or several origins at once (a frame, a docked tool, a side panel).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
pub enum Pages { None, One(String), Unclear }

/// `addresses` holds, for every web area (and the window itself), what was read as its address: `None` when it could not be read.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn pages(web_areas: usize, addresses: &[Option<String>]) -> Pages {
    if web_areas == 0 && addresses.iter().all(Option::is_none) { return Pages::None; }
    let mut origin: Option<String> = None;
    let mut first: Option<String> = None;
    for a in addresses {
        let Some(a) = a else { if web_areas > 0 { return Pages::Unclear; } else { continue } };
        let Some(o) = origin_of(a) else { return Pages::Unclear };
        match &origin { None => { origin = Some(o); first = Some(a.clone()); } Some(known) if *known == o => {} Some(_) => return Pages::Unclear }
    }
    match (web_areas, first) {
        (_, Some(f)) => Pages::One(f),
        _ => Pages::Unclear,
    }
}

/// Whether a closed panel is known to be gone: its element is invalid *and* a complete read of the app's windows no longer holds it.
/// Anything else (a timeout, a partial read) is not known.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence { Present, Absent, Unknown }

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn presence(tree_complete: bool, original_found: bool, original_invalid: bool) -> Presence {
    if original_found { Presence::Present } else if tree_complete && original_invalid { Presence::Absent } else { Presence::Unknown }
}

#[cfg(target_os = "macos")]
pub use live::{choose, page_of, state};

#[cfg(target_os = "macos")]
mod live {
    use super::*;
    use crate::{ax, pid_of};
    use core_foundation::array::CFArray;
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::string::CFString;
    use core_foundation::url::CFURL;
    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    const NODE_LIMIT: usize = 700;

    struct Panel { root: CFType, window: CFType, window_index: usize, owner_pid: i32 }

    #[derive(Clone)]
    struct Lease { pid: i32, window_index: usize, ordinal: usize, owner_pid: i32, created: Instant, window_scoped: bool }

    static LEASES: Mutex<Option<HashMap<String, Lease>>> = Mutex::new(None);

    fn leases<R>(f: impl FnOnce(&mut HashMap<String, Lease>) -> R) -> R {
        let mut g = LEASES.lock().unwrap_or_else(|p| p.into_inner());
        f(g.get_or_insert_with(HashMap::new))
    }

    extern "C" {
        fn AXUIElementGetPid(element: core_foundation_sys::base::CFTypeRef, pid: *mut i32) -> i32;
        fn CFHash(cf: core_foundation_sys::base::CFTypeRef) -> usize;
    }

    fn pid_of_element(el: &CFType) -> Option<i32> {
        let mut pid = 0i32;
        // SAFETY: `el` is a live AX element; the call writes only into `pid`.
        let err = unsafe { AXUIElementGetPid(el.as_CFTypeRef(), &mut pid) };
        (err == 0 && pid > 0).then_some(pid)
    }

    fn array_attr(el: &CFType, name: &str) -> Vec<CFType> {
        let Some(a) = ax::attr(el, name).and_then(|v| v.downcast_into::<CFArray>()) else { return vec![] };
        (0..a.len()).filter_map(|i| a.get(i).map(|p| unsafe { CFType::wrap_under_get_rule(*p) })).collect()
    }

    /// The elements under `root` (itself first), following children and the sheets and contents an app links: bounded, and safe against
    /// a tree that loops.
    fn nodes(root: &CFType, limit: usize) -> Vec<CFType> {
        let mut out = vec![];
        let mut stack = vec![root.clone()];
        let mut seen: HashSet<usize> = HashSet::new();
        while let Some(n) = stack.pop() {
            if out.len() >= limit { break; }
            // SAFETY: `n` is a live CF object.
            let h = unsafe { CFHash(n.as_CFTypeRef()) };
            if !seen.insert(h) { continue; }
            let mut kids = ax::children(&n);
            for attr in ["AXSheets", "AXContents"] { kids.extend(array_attr(&n, attr)); }
            out.push(n);
            stack.extend(kids.into_iter().rev());
        }
        out
    }

    fn role(n: &CFType) -> String { ax::string_attr(n, "AXRole").unwrap_or_default() }
    fn label(n: &CFType) -> String { ax::string_attr(n, "AXTitle").or_else(|| ax::string_attr(n, "AXDescription")).unwrap_or_default() }

    fn panels(pid: i32, window: Option<usize>) -> Vec<Panel> {
        let Some(app) = ax::app_root(pid) else { return vec![] };
        let mut found: Vec<Panel> = vec![];
        for (index, win) in array_attr(&app, "AXWindows").into_iter().enumerate() {
            if window.is_some_and(|w| w != index) { continue; }
            let all = nodes(&win, NODE_LIMIT);
            // what a web page draws is the page's, never a panel: nothing under a web area counts, and a window that holds one is a browser's
            // window, not a panel (its own buttons named Open or Cancel are the page's)
            let in_page: Vec<CFType> = all.iter().filter(|n| role(n) == "AXWebArea").flat_map(|w| nodes(w, NODE_LIMIT)).collect();
            // the innermost qualifying sheet wins over the window that holds it
            for candidate in all.iter().rev() {
                let r = role(candidate);
                if !matches!(r.as_str(), "AXSheet" | "AXDialog" | "AXWindow") { continue; }
                if in_page.iter().any(|n| n == candidate) { continue; }
                let inside = nodes(candidate, NODE_LIMIT);
                if r == "AXWindow" && inside.iter().any(|n| role(n) == "AXWebArea") { continue; }
                let buttons: Vec<String> = inside.iter().filter(|n| role(n) == "AXButton").map(label).collect();
                let browser = inside.iter().any(|n| matches!(role(n).as_str(), "AXBrowser" | "AXOutline"));
                let identifier = ax::string_attr(candidate, "AXIdentifier").unwrap_or_default();
                if !is_open_panel(&Signals { role: &r, identifier: &identifier, buttons: &buttons, has_file_browser: browser }) { continue; }
                if found.iter().any(|known| inside.contains(&known.root)) { continue; }
                let Some(owner_pid) = pid_of_element(candidate) else { continue };
                found.push(Panel { root: candidate.clone(), window: win.clone(), window_index: index, owner_pid });
            }
        }
        found
    }

    fn token() -> String {
        use std::io::Read;
        let mut b = [0u8; 16];
        if std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).is_err() {
            // no random source: the time is the best left, and the lease still needs the same app and panel to match
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            b = t.to_le_bytes();
        }
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    pub fn state(app: &str, window: Option<u32>) -> Result<String, ErrorCode> {
        if !ax::trusted() { return Err(ErrorCode::PermissionDenied); }
        let pid = pid_of(app).ok_or(ErrorCode::NotFound)?;
        let window = window.map(|w| w as usize);
        let found = panels(pid, window);
        let now = Instant::now();
        leases(|l| l.retain(|_, v| now.duration_since(v.created).as_secs() < LEASE_SECS));
        let mut lines = vec![format!("native Open panels linked to the app: {}", found.len())];
        let mut ordinals: HashMap<usize, usize> = HashMap::new();
        for p in &found {
            let ord = { let c = ordinals.entry(p.window_index).or_insert(0); let o = *c; *c += 1; o };
            let id = token();
            leases(|l| { l.insert(id.clone(), Lease { pid, window_index: p.window_index, ordinal: ord, owner_pid: p.owner_pid, created: now, window_scoped: window.is_some() }); });
            lines.push(format!("picker_id={id} window={}", p.window_index));
        }
        if found.len() > 1 { lines.push("more than one panel is open: give window to scope to one".into()); }
        lines.push(format!("Only panels reached through the app's own accessibility tree are listed; a panel run by another process cannot be attributed and is not guessed. Picker ids last {LEASE_SECS} seconds. English Open/Choose/Select controls only."));
        Ok(lines.join("\n"))
    }

    /// The panel a lease stands for, if it is still there and still the one that was listed.
    fn live(l: &Lease) -> Option<Panel> {
        if l.created.elapsed().as_secs() >= LEASE_SECS { return None; }
        let mut all = panels(l.pid, Some(l.window_index));
        if l.ordinal >= all.len() { return None; }
        let p = all.swap_remove(l.ordinal);
        (p.owner_pid == l.owner_pid).then_some(p)
    }

    fn lease_of(app: &str, id: &str) -> Result<Lease, ErrorCode> {
        let pid = pid_of(app).ok_or(ErrorCode::NotFound)?;
        let l = leases(|m| m.get(id).cloned()).ok_or(ErrorCode::NotFound)?;
        if l.pid != pid { return Err(ErrorCode::NotFound); }
        Ok(l)
    }

    /// Where a file chosen in the panel would go, as far as the panel's window says: the one page it holds, nothing web at all (a native
    /// panel), or unclear (no such panel, an unreadable address, or more than one origin: the caller gives such a panel no file).
    pub fn page_of(app: &str, id: &str) -> deskhand_core::PickerPage {
        use deskhand_core::PickerPage;
        let Ok(l) = lease_of(app, id) else { return PickerPage::Unknown };
        let Some(p) = live(&l) else { return PickerPage::Unknown };
        let all = nodes(&p.window, NODE_LIMIT);
        // a window too big to read all of is one that may hold more than was seen
        if all.len() >= NODE_LIMIT { return PickerPage::Unknown; }
        let address = |n: &CFType| -> Option<String> {
            for attr in ["AXDocument", "AXURL"] {
                let Some(v) = ax::attr(n, attr) else { continue };
                let s = v.downcast::<CFURL>().map(|u| u.get_string().to_string()).or_else(|| v.downcast::<CFString>().map(|s| s.to_string())).unwrap_or_default();
                if !s.is_empty() { return Some(s); }
            }
            None
        };
        let areas: Vec<&CFType> = all.iter().filter(|n| role(n) == "AXWebArea").collect();
        let mut addresses: Vec<Option<String>> = areas.iter().map(|n| address(n)).collect();
        // the window's own address (Safari gives its page there) counts too, when it has one
        if let Some(w) = address(&p.window) { addresses.push(Some(w)); }
        match pages(areas.len(), &addresses) {
            Pages::None => PickerPage::Native,
            Pages::One(url) => PickerPage::Page(url),
            Pages::Unclear => PickerPage::Unknown,
        }
    }

    fn button(root: &CFType, names: &[&str]) -> Option<CFType> {
        let m: Vec<CFType> = nodes(root, NODE_LIMIT).into_iter()
            .filter(|n| role(n) == "AXButton" && names.contains(&label(n).trim().to_lowercase().as_str()) && ax::bool_attr(n, "AXEnabled") != Some(false))
            .collect();
        (m.len() == 1).then(|| m[0].clone())
    }

    fn path_field(p: &Panel) -> Option<CFType> {
        let m: Vec<CFType> = nodes(&p.root, NODE_LIMIT).into_iter().filter(|n| {
            if role(n) != "AXTextField" { return false; }
            let id = ax::string_attr(n, "AXIdentifier").unwrap_or_default().to_lowercase();
            label(n).to_lowercase().contains("go to") || id.contains("gotofolder")
        }).collect();
        (m.len() == 1).then(|| m[0].clone())
    }

    /// Whether the panel shows exactly the file selected, and nothing else: every selected row's address is that file's, and at least one is.
    /// Open hands the app everything that is selected, so a second selected row (a multiple-selection panel) would go along with it.
    fn exact_selected(root: &CFType, expected: &str) -> bool {
        let all = nodes(root, NODE_LIMIT);
        // a panel too big to read all of may hold a selected row that was not seen
        if all.len() >= NODE_LIMIT { return false; }
        let mut seen = 0usize;
        for n in all {
            if ax::bool_attr(&n, "AXSelected") != Some(true) { continue; }
            let row = matches!(role(&n).as_str(), "AXRow" | "AXOutlineRow");
            let mut urls = 0usize;
            for c in nodes(&n, 100) {
                let Some(v) = ax::attr(&c, "AXURL") else { continue };
                let s = v.downcast::<CFURL>().map(|u| u.get_string().to_string()).or_else(|| v.downcast::<CFString>().map(|s| s.to_string())).unwrap_or_default();
                if !file_url_matches(&s, expected) { return false; }
                urls += 1;
            }
            // a selected row whose file cannot be read is a file that may go along with the chosen one
            if row && urls == 0 { return false; }
            seen += urls;
        }
        seen > 0
    }

    /// Whether the panel is still anywhere under the app's windows: found, or not found in a read that reached everything.
    fn presence_of(l: &Lease, panel_root: &CFType) -> Presence {
        if l.created.elapsed().as_secs() >= LEASE_SECS { return Presence::Unknown; }
        let Some(app) = ax::app_root(l.pid) else { return Presence::Unknown };
        // a windows list that could not be read (the app is busy) proves nothing about the panel
        if ax::attr(&app, "AXWindows").is_none() { return Presence::Unknown; }
        let windows = array_attr(&app, "AXWindows");
        let mut complete = true;
        let mut found = false;
        for w in &windows {
            let all = nodes(w, 1500);
            if all.len() >= 1500 { complete = false; }
            if all.iter().any(|n| n == panel_root) { found = true; break; }
        }
        let invalid = ax::attr(panel_root, "AXRole").is_none();
        presence(complete, found, invalid)
    }

    pub fn choose(app: &str, id: &str, path: Option<&str>, timeout: Duration) -> Result<String, ErrorCode> {
        if !ax::trusted() { return Err(ErrorCode::PermissionDenied); }
        let lease = lease_of(app, id)?;
        let mut panel = live(&lease).ok_or(ErrorCode::NotFound)?;
        // one panel only: a window scope that now holds two is ambiguous
        let scope = lease.window_scoped.then_some(lease.window_index);
        if let Some(c) = selection_error(panels(lease.pid, scope).len()) { return Err(c); }
        let deadline = Instant::now() + timeout;
        match path {
            None => {
                let cancel = button(&panel.root, &["cancel"]).ok_or(ErrorCode::VerifyFailed)?;
                if !ax::press(&cancel) { return Err(ErrorCode::VerifyFailed); }
            }
            Some(file) => {
                if !exact_selected(&panel.root, file) {
                    if path_field(&panel).is_none() {
                        // Go to Folder needs the keyboard: only when the panel already has it. Nothing is brought to the front.
                        let app_root = ax::app_root(lease.pid).ok_or(ErrorCode::NotFound)?;
                        let active = ax::front_pid() == Some(lease.pid);
                        let focused = ax::attr(&app_root, "AXFocusedWindow").is_some_and(|w| w == panel.window);
                        if !(active && focused) { return Err(ErrorCode::ForegroundRequired); }
                        const KEY_G: u16 = 5;
                        const CMD_SHIFT: u64 = 0x0010_0000 | 0x0002_0000;
                        if !ax::post_key(panel.owner_pid, KEY_G, CMD_SHIFT, None) { return Err(ErrorCode::Unavailable); }
                    }
                    let mut field = None;
                    while Instant::now() < deadline {
                        panel = live(&lease).ok_or(ErrorCode::NotFound)?;
                        field = path_field(&panel);
                        if field.is_some() { break; }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    let field = field.ok_or(ErrorCode::Timeout)?;
                    if !ax::set_string(&field, "AXValue", file) || ax::string_attr(&field, "AXValue").as_deref() != Some(file) { return Err(ErrorCode::VerifyFailed); }
                    let now = live(&lease).ok_or(ErrorCode::NotFound)?;
                    let go = button(&now.root, &["go"]).ok_or(ErrorCode::VerifyFailed)?;
                    if !ax::press(&go) { return Err(ErrorCode::VerifyFailed); }
                    let mut selected = false;
                    while Instant::now() < deadline {
                        panel = live(&lease).ok_or(ErrorCode::NotFound)?;
                        selected = exact_selected(&panel.root, file);
                        if selected { break; }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    // the panel never showed the exact file selected: Open is not pressed
                    if !selected { return Err(ErrorCode::VerifyFailed); }
                }
                // read both the selection and the panel again immediately before the step that cannot be taken back
                if let Some(c) = selection_error(panels(lease.pid, scope).len()) { return Err(c); }
                let now = live(&lease).ok_or(ErrorCode::NotFound)?;
                if !exact_selected(&now.root, file) { return Err(ErrorCode::VerifyFailed); }
                let open = button(&now.root, &["open", "choose", "select"]).ok_or(ErrorCode::VerifyFailed)?;
                if !ax::press(&open) { return Err(ErrorCode::VerifyFailed); }
                panel = now;
            }
        }
        // the press cannot be taken back: the wait for the panel to go has time of its own, not what the steps before it left over
        let deadline = Instant::now() + timeout.max(Duration::from_secs(3));
        while Instant::now() < deadline {
            if presence_of(&lease, &panel.root) == Presence::Absent {
                if !panels(lease.pid, scope).is_empty() { return Err(ErrorCode::VerifyFailed); }
                leases(|m| { m.remove(id); });
                return Ok(if path.is_none() { "cancelled: the Open panel closed".into() } else { "picker_completed: the Open panel closed after the file was chosen. Whether the app took it is not known: check the app or page. Nothing was submitted".into() });
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(ErrorCode::Timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(v: &[&str]) -> Vec<String> { v.iter().map(|s| s.to_string()).collect() }

    #[test]
    fn an_open_panel_has_cancel_and_open_and_a_browser_and_is_not_a_save_panel() {
        let open = |buttons: &[&str], id: &str, browser: bool, role: &str| is_open_panel(&Signals { role, identifier: id, buttons: &b(buttons), has_file_browser: browser });
        assert!(open(&["Cancel", "Open"], "", true, "AXSheet"));
        assert!(open(&["cancel", "Choose"], "OpenPanel", false, "AXDialog"));
        assert!(open(&[" Cancel ", "Select"], "x", true, "AXWindow"));
        assert!(!open(&["Cancel", "Open"], "", false, "AXSheet"), "an Open button alone is not enough");
        assert!(!open(&["Cancel", "Save", "Open"], "", true, "AXSheet"), "a save panel");
        assert!(!open(&["Open"], "OpenPanel", true, "AXSheet"), "no cancel");
        assert!(!open(&["Cancel", "Open"], "", true, "AXGroup"));
    }

    #[test]
    fn the_number_of_panels_decides_whether_there_is_one_to_use() {
        assert_eq!(selection_error(0), Some(ErrorCode::NotFound));
        assert_eq!(selection_error(1), None);
        assert_eq!(selection_error(2), Some(ErrorCode::Conflict));
    }

    // (file addresses are what macOS panels report; a Windows verbatim path has no such spelling, and nothing else uses this there)
    #[cfg(unix)]
    #[test]
    fn a_selected_row_is_the_file_only_when_its_whole_url_is_the_file() {
        let dir = std::env::temp_dir().join(format!("dh-picker-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("my file.txt");
        std::fs::write(&f, "x").unwrap();
        let real = std::fs::canonicalize(&f).unwrap().to_string_lossy().into_owned();
        let enc = real.replace(' ', "%20");
        assert!(file_url_matches(&format!("file://{enc}"), &real));
        assert!(file_url_matches(&format!("file://localhost{enc}"), &real));
        assert!(!file_url_matches(&format!("file://evil.test{enc}"), &real), "another host");
        assert!(!file_url_matches("file:///elsewhere/my%20file.txt", &real), "the same name in another folder");
        assert!(!file_url_matches("my file.txt", &real), "a bare name");
        assert!(!file_url_matches(&format!("https://a.test{enc}"), &real));
        assert!(!file_url_matches("file:///%00", &real) && !file_url_matches("file:///%zz", &real));
        // a link that leads to the file is not the file: it could be pointed elsewhere before Open is pressed
        {
            let link = dir.join("link.txt");
            std::os::unix::fs::symlink(&f, &link).unwrap();
            let link_url = format!("file://{}", std::fs::canonicalize(&dir).unwrap().join("link.txt").to_string_lossy().replace(' ', "%20"));
            assert!(!file_url_matches(&link_url, &real));
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_pages_in_a_window_are_one_origin_or_none_and_anything_else_is_unclear() {
        let s = |x: &str| Some(x.to_string());
        assert_eq!(pages(0, &[]), Pages::None, "a native panel");
        assert_eq!(pages(1, &[s("https://a.test/x?y")]), Pages::One("https://a.test/x?y".into()));
        assert_eq!(pages(2, &[s("https://a.test/x"), s("https://A.test/other")]), Pages::One("https://a.test/x".into()), "the same origin twice is the one page");
        assert_eq!(pages(2, &[s("https://a.test/x"), s("https://b.test/")]), Pages::Unclear, "a frame or tool from another origin");
        assert_eq!(pages(2, &[s("https://a.test/x"), None]), Pages::Unclear, "an address that could not be read");
        assert_eq!(pages(1, &[s("file:///tmp/x.html")]), Pages::Unclear, "not an http(s) page");
        assert_eq!(pages(1, &[None]), Pages::Unclear);
        assert_eq!(pages(1, &[s("https://u:p@a.test/")]), Pages::Unclear, "an address with credentials is not read as an origin");
        assert_eq!(origin_of("HTTPS://Example.com:8443/a/b"), Some("https://example.com:8443".into()));
        assert_eq!(origin_of("javascript:alert(1)"), None);
    }

    #[test]
    fn a_panel_is_gone_only_when_it_is_invalid_and_the_read_was_complete() {
        assert_eq!(presence(true, true, false), Presence::Present);
        assert_eq!(presence(true, false, true), Presence::Absent);
        assert_eq!(presence(false, false, true), Presence::Unknown, "a partial read proves nothing");
        assert_eq!(presence(true, false, false), Presence::Unknown, "still valid, only not found");
    }
}
