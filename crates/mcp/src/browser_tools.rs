//! Browser tools: tabs, navigation, forms, keys, hover and a picture of the visible page. A separate
//! module so the engine's own tool list in `tools.rs` stays one block to read.
//!
//! The browser is an "app" like any other (`Chrome`, `Firefox`): its elements have ids from `read_tree`, and
//! `browser_fill`, `browser_select_option`, `browser_hover` and `browser_press_key` are the ordinary
//! `Action`s on it, so the lease, the audit log (which never holds typed text), the user stop and the budgets
//! apply unchanged. Tabs and navigation are `Capability::Browser` requests. Which sites are allowed is
//! decided by the daemon's site policy, never by the page.
use crate::backend::Backend;
use crate::tools::{args, explain, run_action_plain, ToolResult};
use deskhand_core::{quote, quote_title, token, Action, BrowserOp, CapResult, Capability, ElementId, ErrorCode, Pointer, Spot, TabInfo, TabOwner, Verb};
use serde::Deserialize;
use serde_json::{json, Value};

/// The names of the tools here, for the dispatcher.
pub(crate) const NAMES: [&str; 10] = [
    "browser_tabs", "browser_open_tab", "browser_select_tab", "browser_close_tab", "browser_navigate",
    "browser_fill", "browser_select_option", "browser_hover", "browser_press_key", "browser_screenshot",
];

pub(crate) fn list() -> Value {
    let app = json!({"type": "string", "description": "The browser, e.g. \"Chrome\""});
    let tab = json!({"type": "integer", "description": "Tab id from browser_tabs"});
    let id = json!({"type": "string", "description": "Element id from read_tree"});
    let url = json!({"type": "string", "description": "Full address, http:// or https://"});
    json!([
        {
            "name": "browser_tabs",
            "title": "List browser tabs",
            "description": "List the browser's tabs: id, title, address, which is active, and which you opened or took over. A tab on a site the policy forbids is listed by id only. Needs the deskhand extension.",
            "inputSchema": {"type": "object", "properties": {"app": app}, "required": ["app"]},
            "annotations": {"readOnlyHint": true, "idempotentHint": true, "openWorldHint": false}
        },
        {
            "name": "browser_open_tab",
            "title": "Open a tab",
            "description": "Open a background tab at `url` and make it the tab read_tree and the other browser_ tools use. Checked against the allowed sites before opening and again for where it lands after redirects (a forbidden landing closes the tab: policy_blocked). Tabs you open are closed when you disconnect.",
            "inputSchema": {"type": "object", "properties": {"app": app, "url": url}, "required": ["app", "url"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true}
        },
        {
            "name": "browser_select_tab",
            "title": "Switch to a tab",
            "description": "Show a tab in its window (this changes what the person sees) and take it over as the tab read_tree and the other browser_ tools use. Refused for a forbidden site. A tab you take over is released, not closed, when you disconnect.",
            "inputSchema": {"type": "object", "properties": {"app": app, "tab": tab}, "required": ["app", "tab"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        },
        {
            "name": "browser_close_tab",
            "title": "Close a tab",
            "description": "Close a tab you opened or took over. Any other tab is refused.",
            "inputSchema": {"type": "object", "properties": {"app": app, "tab": tab}, "required": ["app", "tab"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false}
        },
        {
            "name": "browser_navigate",
            "title": "Go to an address in a tab",
            "description": "Navigate a tab you opened or took over (default: the current one) to `url`. Checked against the allowed sites before and after redirects, like browser_open_tab; a forbidden landing blanks the tab (policy_blocked). Ids from before are gone: read_tree again.",
            "inputSchema": {"type": "object", "properties": {"app": app, "url": url, "tab": {"type": "integer", "description": "Default: the current tab"}}, "required": ["app", "url"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true}
        },
        {
            "name": "browser_fill",
            "title": "Fill a form field",
            "description": "Replace the value of a text field, text area, rich-text box or checkbox (`true` or `false`) and read it back; it says if the page did not keep it. Never submits. Password fields are refused: ask the person.",
            "inputSchema": {"type": "object", "properties": {"app": app, "id": id, "text": {"type": "string", "description": "The new value (at most 100000 characters)"}}, "required": ["app", "id", "text"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false}
        },
        {
            "name": "browser_select_option",
            "title": "Choose an option in a select",
            "description": "Choose an option of a `<select>` by its visible label (or its value), and read it back. An option that is missing, shared by two, or disabled is refused.",
            "inputSchema": {"type": "object", "properties": {"app": app, "id": id, "option": {"type": "string"}}, "required": ["app", "id", "option"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false}
        },
        {
            "name": "browser_hover",
            "title": "Hover over an element",
            "description": "Send pointer and mouse move events over an element so scripted hover menus and tooltips can react. They are synthetic (isTrusted false): CSS :hover does not change. Not read back.",
            "inputSchema": {"type": "object", "properties": {"app": app, "id": id}, "required": ["app", "id"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        },
        {
            "name": "browser_press_key",
            "title": "Press a key in the page",
            "description": "Dispatch keydown, keypress and keyup for a key or chord (`Enter`, `Escape`, `shift+Tab`) to the focused element, or to `id` after focusing it. They are synthetic (isTrusted false): the page's key handlers run, but typing, Tab moving focus and Enter submitting a form do not happen: use browser_fill to enter text and press the button to submit. Characters are refused in password fields. Not read back.",
            "inputSchema": {"type": "object", "properties": {"app": app, "key": {"type": "string", "description": "e.g. Enter, Escape, ArrowDown as Down, cmd+k"}, "id": {"type": "string", "description": "Element to focus first"}}, "required": ["app", "key"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false}
        },
        {
            "name": "browser_screenshot",
            "title": "Picture of the visible page",
            "description": "A picture of the page shown in the current tab (the tab must be the visible one: browser_select_tab first). It shows everything rendered, frames and canvases included, passwords too if the page reveals them; it is refused for forbidden sites and dropped if the page moves to one meanwhile. Pixels are picture pixels, not screen points. `max_side` shrinks the longer side (default 1568).",
            "inputSchema": {"type": "object", "properties": {"app": app, "max_side": {"type": "integer", "minimum": 64, "maximum": 4096}}, "required": ["app"]},
            "annotations": {"readOnlyHint": true, "idempotentHint": false, "openWorldHint": false}
        }
    ])
}

/// What a model can do about each refusal, in browser terms.
fn why(code: ErrorCode, app: Option<&str>) -> String {
    let hint = match code {
        ErrorCode::PolicyBlocked => "the site policy does not allow that address, or the page redirected somewhere it does not allow (that tab was closed or blanked and never read). The person who started deskhand chooses the sites; do not retry or look for another route",
        ErrorCode::NotFound => "no such tab, or it is not one you opened or took over (browser_tabs shows which are yours), or the element id is stale: read_tree again, and after browser_navigate or a page change ids are gone. If there is no tab yet, browser_open_tab first",
        ErrorCode::InvalidInput => "the arguments were not valid: an address must be a full http:// or https:// URL; a select option must be one visible option; a checkbox takes true or false; a key must be a name like Enter or a chord like cmd+k",
        ErrorCode::ForegroundRequired => "only the tab that is showing in its window can be photographed, and deskhand will not switch tabs for a picture: browser_select_tab it first (that changes what the person sees) or ask them",
        ErrorCode::Unsupported => "the page does not allow that (a password field, a read-only or disabled field, an element that is not a field), or this browser has no such command",
        ErrorCode::VerifyFailed => "the page did not keep the value (the field reverted it or changed it); read_tree to see what it holds before retrying",
        ErrorCode::Unavailable => "the browser did not answer: is the deskhand extension installed and the browser open? (`doctor` says if one is attached)",
        _ => return explain(code, app),
    };
    format!("error: {code}: {hint}")
}

#[derive(Deserialize)]
struct AppArg { app: String }
#[derive(Deserialize)]
struct OpenArgs { app: String, url: String }
#[derive(Deserialize)]
struct TabArgs { app: String, tab: i64 }
#[derive(Deserialize)]
struct NavArgs { app: String, url: String, tab: Option<i64> }
#[derive(Deserialize)]
struct FillArgs { app: String, id: String, text: String }
#[derive(Deserialize)]
struct OptionArgs { app: String, id: String, option: String }
#[derive(Deserialize)]
struct IdArgs { app: String, id: String }
#[derive(Deserialize)]
struct KeyArgs { app: String, key: String, id: Option<String> }
#[derive(Deserialize)]
struct ShotArgs { app: String, max_side: Option<u32> }

/// One tab as a line. Title and address are the page's, so they are quoted; a tab the policy hides has neither.
fn tab_line(t: &TabInfo) -> String {
    let mut s = format!("tab {}", t.id);
    if t.active { s.push_str(" [active]"); }
    match t.owner {
        Some(TabOwner::Created) => s.push_str(" [yours: you opened it]"),
        Some(TabOwner::Adopted) => s.push_str(" [yours: you took it over]"),
        None => {}
    }
    match (&t.title, &t.url) {
        (Some(title), Some(url)) => s.push_str(&format!(" {} {}", quote_title(title), quote(&deskhand_core::snippet(url, 300)))),
        _ => s.push_str(" [blocked by site policy: no title or address]"),
    }
    if t.loading { s.push_str(" (still loading: read it again before relying on it)"); }
    s
}

fn request(b: &mut impl Backend, app: &str, op: BrowserOp) -> Result<CapResult, ToolResult> {
    b.capability(&Capability::Browser { app: app.to_string(), op }).map_err(|c| {
        let d = b.error_detail();
        let text = why(c, Some(app));
        ToolResult::err(match d { Some(d) => format!("{text}. Detail: {d}"), None => text })
    })
}

fn tab_answer(r: CapResult, what: &str) -> ToolResult {
    match r {
        CapResult::Tab(t) => ToolResult::ok(format!("{what}: {}", tab_line(&t))),
        _ => ToolResult::err("error: unsupported: unexpected answer".into()),
    }
}

pub(crate) fn call<B: Backend>(b: &mut B, name: &str, arguments: &Value) -> Option<ToolResult> {
    Some(match name {
        "browser_tabs" => {
            let a: AppArg = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            match request(b, &a.app, BrowserOp::Tabs) {
                Ok(CapResult::Tabs { tabs }) if tabs.is_empty() => ToolResult::ok("no tabs".into()),
                Ok(CapResult::Tabs { tabs }) => ToolResult::ok(format!("{} tabs\n{}", tabs.len(), tabs.iter().map(tab_line).collect::<Vec<_>>().join("\n"))),
                Ok(_) => ToolResult::err("error: unsupported: unexpected answer".into()),
                Err(e) => e,
            }
        }
        "browser_open_tab" => {
            let a: OpenArgs = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            match request(b, &a.app, BrowserOp::OpenTab { url: a.url }) {
                Ok(r) => { let mut t = tab_answer(r, "opened (in the background; now the tab read_tree reads, closed when you disconnect)"); if !t.is_error { t.text.push_str("\nread_tree to see the page"); } t }
                Err(e) => e,
            }
        }
        "browser_select_tab" => {
            let a: TabArgs = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            match request(b, &a.app, BrowserOp::SelectTab { tab: a.tab }) { Ok(r) => tab_answer(r, "now showing and working in"), Err(e) => e }
        }
        "browser_close_tab" => {
            let a: TabArgs = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            match request(b, &a.app, BrowserOp::CloseTab { tab: a.tab }) {
                Ok(CapResult::Done { summary, .. }) => ToolResult::ok(summary),
                Ok(_) => ToolResult::err("error: unsupported: unexpected answer".into()),
                Err(e) => e,
            }
        }
        "browser_navigate" => {
            let a: NavArgs = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            match request(b, &a.app, BrowserOp::Navigate { url: a.url, tab: a.tab }) {
                Ok(r) => { let mut t = tab_answer(r, "navigated"); if !t.is_error { t.text.push_str("\nelement ids from before are gone: read_tree"); } t }
                Err(e) => e,
            }
        }
        "browser_fill" => {
            let a: FillArgs = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            run_action_plain(b, &a.app, Action::SetValue(ElementId(a.id), a.text), why)
        }
        "browser_select_option" => {
            let a: OptionArgs = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            // the page agent would also set a text field to whatever it is given, so say what this tool is for
            match b.tree_view(&a.app, false) {
                Ok(t) => match t.find_by_id(&a.id) {
                    Some(n) if n.role == "AXPopUpButton" => {}
                    Some(n) => return Some(ToolResult::err(format!("error: invalid_input: {} is {}, not a select; use browser_fill for fields and checkboxes", token(&a.id), token(&n.role)))),
                    None => return Some(ToolResult::err(why(ErrorCode::NotFound, Some(&a.app)))),
                },
                Err(c) => return Some(ToolResult::err(why(c, Some(&a.app)))),
            }
            run_action_plain(b, &a.app, Action::SetValue(ElementId(a.id), a.option), why)
        }
        "browser_hover" => {
            let a: IdArgs = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            run_action_plain(b, &a.app, Action::Pointer(Pointer::Hover { at: Spot::Element(ElementId(a.id)) }), why)
        }
        "browser_press_key" => {
            let a: KeyArgs = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            if deskhand_core::parse_chord(&a.key).is_none() {
                return Some(ToolResult::err(format!("error: invalid_input: {:?} is not a key; use names like Enter, Escape, Tab, Left, F5 or chords like cmd+k", a.key)));
            }
            if let Some(id) = a.id {
                let focused = run_action_plain(b, &a.app, Action::Perform(ElementId(id), Verb::Focus), why);
                if focused.is_error { return Some(focused); }
            }
            run_action_plain(b, &a.app, Action::Key(a.key), why)
        }
        "browser_screenshot" => {
            let a: ShotArgs = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            match request(b, &a.app, BrowserOp::Screenshot { max_side: a.max_side }) {
                Ok(CapResult::Image(i)) => {
                    let mut r = ToolResult::ok(format!("the visible page {}, {}x{} pixels (picture pixels: there is no screen position)", quote_title(&i.title), i.width_px, i.height_px));
                    r.images.push(("image/png".into(), i.png_b64));
                    r
                }
                Ok(_) => ToolResult::err("error: unsupported: unexpected answer".into()),
                Err(e) => e,
            }
        }
        _ => return None,
    })
}
