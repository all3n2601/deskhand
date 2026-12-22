//! `browser_fill` with `entries`: fill a whole form in one call and answer with only what did not take (R6.9).
//!
//! A batch is a plan first. The page's fields are read once (`browser_form_snapshot`'s read, without re-reading the
//! outline, so the engine's self-heal still compares against what the agent last saw) and every entry is judged
//! against it: an id that is not a field of the current tab, a field named twice, or a value of the wrong shape (a
//! list for a text field, text for a checkbox) refuses the whole call and nothing changes. A secret, a read-only
//! field and one the fill does not write are set aside up front as not attempted, with the reason; a secret's value
//! is never echoed back.
//!
//! Then each field goes through the engine's own single-field fill (`Action::SetValue`, what `browser_fill` and
//! `browser_select_option` send), one `act` per field, so the approval rules, the secret guard, the budgets, the stop
//! key, the audit log and the read-back apply to every field exactly as they do to a lone call. Unlike `run_steps`, a
//! field the page does not keep (it reverts or rewrites the value), one it refuses, or an option that is not there is
//! recorded and the next field is filled. What stops the run is anything that is about the page or the session rather
//! than the field: the page moved, the field vanished, a dialog opened (the engine answers `not_found` or `conflict`),
//! a stop, an empty budget, a policy refusal, a timeout. The answer then says which fields were kept (filled and not
//! undone) and which were not tried. Nothing is ever submitted and no key is pressed.
//!
//! A rule that asks a person to approve fills is judged once, before anything changes (every field of one call is in
//! the same app, tab and site, so the rule is the same for all of them): such a batch is refused whole, and the fields
//! are filled one at a time with `browser_fill`, each approved on its own.
use crate::backend::Backend;
use crate::browser_tools::{form_view, why, FormView};
use crate::tools::{args, ToolResult};
use deskhand_core::{parse_path, quote, token, Action, ElementId, ErrorCode, FormField, PlanVerdict};
use serde::Deserialize;
use serde_json::Value;

/// The most entries one call takes.
pub(crate) const MAX_ENTRIES: usize = 40;
/// The most fields that did not commit listed one per line; the rest are counted.
const MAX_LISTED: usize = 10;
/// The longest text one field takes (the browser's own limit for a fill).
const MAX_TEXT: usize = 100_000;

#[derive(Deserialize)]
struct BatchArgs { app: String, entries: Vec<Entry>, return_state: Option<bool> }

#[derive(Deserialize)]
struct Entry {
    id: String,
    // `text` is what a single `browser_fill` calls it: taken too, so a model that writes it is not refused for a word
    #[serde(alias = "text")]
    value: Option<Value>,
}

/// One field the plan will fill.
struct Fill {
    /// Where the entry is in the call (the answer lists in that order).
    at: usize,
    /// The element the value goes to: the entry's own id, or for a radio given by its option, that option's radio.
    target: String,
    /// The value as the engine's fill takes it (`true`/`false`, a label, a JSON list for a multiple select).
    value: String,
}

/// What became of an entry that was not committed.
struct Miss { at: usize, reason: String, tried: bool }

/// Whether this call is a batch (`entries` given). The caller sends it here; a single fill stays as it was.
pub(crate) fn is_batch(arguments: &Value) -> bool { arguments.get("entries").is_some() }

pub(crate) fn run<B: Backend>(b: &mut B, arguments: &Value) -> ToolResult {
    if arguments.get("id").is_some() || arguments.get("text").is_some() {
        return ToolResult::err("error: invalid_input: give `id` and `text` for one field, or `entries` for several, not both. Nothing was changed".into());
    }
    let a: BatchArgs = match args(arguments) { Ok(a) => a, Err(e) => return e };
    if a.entries.is_empty() || a.entries.len() > MAX_ENTRIES {
        return ToolResult::err(format!("error: invalid_input: `entries` is 1 to {MAX_ENTRIES} fields (got {}). Nothing was changed", a.entries.len()));
    }
    let app = a.app.as_str();
    let before = match form_view(b, app, false) { Ok(v) => v, Err(e) => return e };
    // the names the model knows the fields by; something that is not a position at all is shown as given, not named
    let names: Vec<String> = a.entries.iter().map(|e| if parse_path(&e.id).is_some() { b.refs().name(app, &e.id) } else { token(&e.id) }).collect();

    // ---- the plan: every entry judged against the page as it is now, before anything changes ----
    let mut problems = vec![];
    let mut fills: Vec<Fill> = vec![];
    let mut misses: Vec<Miss> = vec![];
    let mut taken: Vec<String> = vec![]; // elements an entry names or sets
    let mut groups: Vec<String> = vec![]; // radio groups an entry chooses in
    for (at, e) in a.entries.iter().enumerate() {
        let name = &names[at];
        let Some(f) = field(&before, &e.id) else {
            problems.push(if before.truncated {
                format!("{name} is not among the fields listed for the current tab (the page has more than are listed: fill that one with browser_fill alone)")
            } else {
                format!("{name} is not a field of the current tab (browser_form_snapshot lists them)")
            });
            continue;
        };
        if taken.contains(&f.id) { problems.push(format!("{name} is named twice")); continue; }
        taken.push(f.id.clone());
        if let Some(why) = set_aside(f) { misses.push(Miss { at, reason: why, tried: false }); continue; }
        let Some(v) = &e.value else { problems.push(format!("{name} has no `value`")); continue; };
        match value_for(f, v, &before) {
            Ok(Ok((target, value))) => {
                if target != f.id && taken.contains(&target) { problems.push(format!("{name} chooses an option another entry also names")); continue; }
                if let Some(g) = f.group.as_ref().filter(|_| f.kind == "radio") {
                    if groups.contains(g) { problems.push(format!("{name} chooses in a radio group another entry already chooses in")); continue; }
                    groups.push(g.clone());
                }
                taken.push(target.clone());
                fills.push(Fill { at, target, value });
            }
            Ok(Err(why)) => misses.push(Miss { at, reason: why, tried: false }),
            Err(bad) => problems.push(format!("{name} {bad}")),
        }
    }
    if !problems.is_empty() {
        let n = problems.len();
        let mut text = format!("error: invalid_input: the plan was refused and nothing was changed: {}", problems.into_iter().take(MAX_LISTED).collect::<Vec<_>>().join("; "));
        if n > MAX_LISTED { text.push_str(&format!("; and {} more", n - MAX_LISTED)); }
        return ToolResult::err(text);
    }

    // ---- an `ask` rule holds every fill of this call alike: judge it once, before the first change ----
    if let Some(first) = fills.first() {
        if matches!(b.plan(app, &Action::SetValue(ElementId(first.target.clone()), first.value.clone())), Ok(p) if p.verdict == PlanVerdict::WouldAsk) {
            return ToolResult::err("error: invalid_input: a rule asks a person to approve each fill, so a batch cannot run and nothing was changed. Fill the fields one at a time with browser_fill (`id` and `text`); each is then asked about, and approved, on its own".into());
        }
    }

    // ---- each field through the engine's own fill; a field that does not take its value does not stop the rest ----
    let mut committed = vec![];
    let mut stop: Option<(usize, String)> = None; // (index in `fills` it stopped at, why)
    let mut after: Option<Result<FormView, ToolResult>> = None;
    for (i, f) in fills.iter().enumerate() {
        match b.act(app, &Action::SetValue(ElementId(f.target.clone()), f.value.clone())) {
            Ok(o) if o.verified => committed.push(f.at),
            Ok(_) => misses.push(Miss { at: f.at, reason: "the page did not confirm the value".into(), tried: true }),
            Err(c) => {
                let detail = b.error_detail();
                match c {
                    ErrorCode::VerifyFailed => misses.push(Miss { at: f.at, reason: "the page did not keep it (it reverted or rewrote the value)".into(), tried: true }),
                    ErrorCode::Unsupported => misses.push(Miss { at: f.at, reason: "the page refused it (read-only, disabled, or not a field the fill writes)".into(), tried: true }),
                    ErrorCode::InvalidInput => misses.push(Miss { at: f.at, reason: if kind_of(&before, &f.target) == "select" { "no single enabled option by that label or value".into() } else { "the field does not take that value".into() }, tried: true }),
                    ErrorCode::RiskyBlocked => misses.push(Miss { at: f.at, reason: "refused by the risky-action rule".into(), tried: true }),
                    ErrorCode::NotFound | ErrorCode::Conflict => {
                        // the page changed shape: say how, from a fresh read, and keep that read for what the fields hold now
                        let now = form_view(b, app, false);
                        let how = match &now {
                            Err(_) => "the page does not answer (a dialog may be open: browser_dialog)".to_string(),
                            Ok(v) if v.url != before.url => format!("the page moved to another address ({})", quote(&head(&v.url, 120))),
                            Ok(v) if field(v, &f.target).is_none() => "the field is gone from the page".to_string(),
                            Ok(_) if c == ErrorCode::Conflict => "a dialog is open or the page changed".to_string(),
                            Ok(_) => "the page changed while it was being filled".to_string(),
                        };
                        after = Some(now);
                        stop = Some((i, how));
                        break;
                    }
                    _ => {
                        let mut w = why(c, Some(app)).trim_start_matches("error: ").to_string();
                        if let Some(d) = detail { w.push_str(&format!(". Detail: {d}")); }
                        if c == ErrorCode::ApprovalRequired { w.push_str(". Fill that field alone with browser_fill and the approval_id, then send the fields after it"); }
                        stop = Some((i, w));
                        break;
                    }
                }
            }
        }
    }
    let total = a.entries.len();
    let ok = committed.len() == total;
    let return_state = a.return_state == Some(true);
    if ok && !return_state {
        return ToolResult::ok(format!("{total} of {total} committed (each read back; nothing submitted)"));
    }

    // ---- what the page holds now, read once for every field that did not take, and for return_state ----
    let now = match after {
        Some(Ok(v)) if !return_state => Ok(v),
        _ if misses.iter().any(|m| m.tried) || stop.is_some() || return_state => form_view(b, app, return_state),
        _ => Err(ToolResult::err(String::new())),
    };
    let mut text = if ok {
        format!("{total} of {total} committed (each read back; nothing submitted)")
    } else {
        format!("{} of {total} committed (nothing submitted); not committed:", committed.len())
    };
    let stopped_at = stop.as_ref().map(|(i, _)| fills[*i].at);
    if let Some(at) = stopped_at { misses.push(Miss { at, reason: "the run stopped here (below)".into(), tried: true }); }
    misses.sort_by_key(|m| m.at);
    for m in misses.iter().take(MAX_LISTED) {
        let e = &a.entries[m.at];
        let f = field(&before, &e.id);
        let label = f.map_or(String::new(), |f| if f.name.is_empty() { String::new() } else { format!(" {}", quote(&head(&f.name, 60))) });
        let wanted = match (f, &e.value) {
            (Some(f), _) if f.secret => "(not shown)".to_string(),
            (_, Some(v)) => shown_value(v),
            (_, None) => "(none)".to_string(),
        };
        if m.tried {
            let target = fills.iter().find(|x| x.at == m.at).map_or(e.id.as_str(), |x| x.target.as_str());
            let found = match &now { Ok(v) => found(v, target), Err(_) => "(not read)".to_string() };
            text.push_str(&format!("\n{}{label} wanted {wanted} found {found}: {}", names[m.at], m.reason));
        } else {
            text.push_str(&format!("\n{}{label} not attempted: {}", names[m.at], m.reason));
        }
    }
    if misses.len() > MAX_LISTED { text.push_str(&format!("\nand {} more not committed", misses.len() - MAX_LISTED)); }
    if let Some((i, how)) = &stop {
        let list = |v: Vec<usize>| if v.is_empty() { "none".to_string() } else { v.iter().map(|at| names[*at].clone()).collect::<Vec<_>>().join(", ") };
        let kept: Vec<usize> = committed.clone();
        let untried: Vec<usize> = fills[i + 1..].iter().map(|f| f.at).collect();
        text.push_str(&format!("\nstopped at {}: {how}\nkept (filled and not undone): {}\nnot tried: {}", names[fills[*i].at], list(kept), list(untried)));
    }
    if return_state {
        match &now {
            Ok(v) => { text.push_str("\n\n"); text.push_str(&v.render()); }
            Err(e) => text.push_str(&format!("\n\n(no fresh read: {})", e.text)),
        }
    }
    if ok { ToolResult::ok(text) } else { ToolResult::err(text) }
}

/// The field of the list at this position, if the page has one there.
fn field<'a>(v: &'a FormView, id: &str) -> Option<&'a FormField> { v.fields.iter().map(|(_, f)| f).find(|f| f.id == id) }

fn kind_of<'a>(v: &'a FormView, id: &str) -> &'a str { field(v, id).map_or("", |f| f.kind.as_str()) }

/// Why a field is not filled at all, judged from the list alone: a secret, a read-only field, one the fill does not write.
fn set_aside(f: &FormField) -> Option<String> {
    if f.secret { return Some("a secret: ask the person to enter it (browser_request_credentials)".into()); }
    if !f.editable { return Some("read-only or disabled".into()); }
    f.unsupported.as_ref().map(|u| format!("not filled: {u}"))
}

/// The engine's value for a field, or why not. `Err` is a plan error (the value has the wrong shape for that kind of
/// field: the call is refused); `Ok(Err)` is a field set aside (a radio option that is not there).
fn value_for(f: &FormField, v: &Value, page: &FormView) -> Result<Result<(String, String), String>, String> {
    let text = |v: &Value| -> Option<String> {
        match v { Value::String(s) => Some(s.clone()), Value::Number(n) => Some(n.to_string()), _ => None }
    };
    let long = |s: &str| s.chars().count() > MAX_TEXT;
    let one = |s: String| if long(&s) { Err(format!("is longer than {MAX_TEXT} characters")) } else { Ok(Ok((f.id.clone(), s))) };
    match f.kind.as_str() {
        "checkbox" => match v {
            Value::Bool(x) => Ok(Ok((f.id.clone(), x.to_string()))),
            Value::String(s) if matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "false") => Ok(Ok((f.id.clone(), s.trim().to_ascii_lowercase()))),
            _ => Err("is a checkbox: give true or false".into()),
        },
        "radio" => match v {
            Value::Bool(true) => Ok(Ok((f.id.clone(), "true".into()))),
            Value::Bool(false) => Err("is a radio: a radio is turned off by choosing another option of its group (give that option's label)".into()),
            Value::String(s) => {
                // the option of this radio's group whose label it is (a radio with no group is its own group)
                let same = |x: &FormField| x.kind == "radio" && x.id != f.id && f.group.is_some() && x.group == f.group;
                let group: Vec<&FormField> = std::iter::once(f).chain(page.fields.iter().map(|(_, x)| x).filter(|x| same(x))).collect();
                let want = norm(s);
                let mut hits: Vec<&&FormField> = group.iter().filter(|x| x.option.as_deref().map(norm) == Some(want.clone())).collect();
                if hits.is_empty() { hits = group.iter().filter(|x| x.option.as_deref().map(|o| norm(o).to_lowercase()) == Some(want.to_lowercase())).collect(); }
                match hits.as_slice() {
                    [one] if one.secret || !one.editable || one.unsupported.is_some() => Ok(Err(set_aside(one).unwrap_or_default())),
                    [one] => Ok(Ok((one.id.clone(), "true".into()))),
                    [] => Ok(Err(format!("no option {} in this group (options: {})", quote(&head(s, 60)), group.iter().filter_map(|x| x.option.as_deref()).map(|o| quote(&head(o, 40))).collect::<Vec<_>>().join(", ")))),
                    _ => Ok(Err(format!("more than one option is called {}", quote(&head(s, 60))))),
                }
            }
            _ => Err("is a radio: give the label of the option to choose".into()),
        },
        "select" if f.multiple => match v {
            Value::Array(list) if !list.is_empty() && list.len() <= 100 && list.iter().all(Value::is_string) => one(serde_json::to_string(list).unwrap_or_default()),
            Value::String(s) => one(serde_json::to_string(&[s]).unwrap_or_default()),
            _ => Err("is a multiple select: give a list of 1 to 100 option labels".into()),
        },
        "select" => match v {
            Value::String(s) => one(s.clone()),
            Value::Array(list) if list.len() == 1 && list[0].is_string() => one(list[0].as_str().unwrap_or_default().to_string()),
            _ => Err("is a select that takes one option: give its label".into()),
        },
        _ => match text(v) {
            Some(s) => one(s),
            None => Err(format!("is a {} field: give its text", f.kind)),
        },
    }
}

/// What a field holds now, for the answer. A secret's value is never shown (the list has none to show).
fn found(v: &FormView, id: &str) -> String {
    match field(v, id) {
        None => "(gone)".into(),
        Some(f) if f.secret => "(not shown)".into(),
        Some(f) => match (f.checked, &f.value) {
            (Some(c), _) => c.to_string(),
            (None, Some(s)) => quote(&head(s, 60)),
            (None, None) => "(nothing)".into(),
        },
    }
}

/// The value an entry asked for, short and quoted (it is the model's own, but may carry the page's words).
fn shown_value(v: &Value) -> String {
    match v {
        Value::String(s) => quote(&head(s, 60)),
        Value::Array(l) => format!("[{}]", l.iter().map(shown_value).collect::<Vec<_>>().join(", ")),
        other => head(&other.to_string(), 60),
    }
}

fn norm(s: &str) -> String { s.split_whitespace().collect::<Vec<_>>().join(" ") }

/// The first `max` characters of `s`, marked when cut.
fn head(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}…", s.chars().take(max).collect::<String>()) }
}
