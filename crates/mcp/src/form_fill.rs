//! `browser_fill` with `entries`: fill a whole form in one call and answer with only what did not take (R6.9).
//!
//! A batch is a plan first. The page's fields are read once (`browser_form_snapshot`'s read, without re-reading the
//! outline, so the engine's self-heal still compares against what the agent last saw) and every entry is judged
//! against it: an id that is not a field of the current tab, a field named twice, or a value of the wrong shape (a
//! list for a text field, text for a checkbox) refuses the whole call and nothing changes. A secret, a read-only
//! field and one the fill does not write are set aside up front as not attempted, with the reason; a value meant for
//! a field that is, or has since become, a secret is never echoed back.
//!
//! Then every fill is dry-run (`plan`) before the first one is written, for two things:
//! - an `ask` rule. If a person would be asked to approve any one of the fills, the whole batch is refused and nothing
//!   is written: a batch is never half-run up to a held approval. (Every fill is judged, not only the first: one may
//!   already be approved and the next not.)
//! - which element the engine will write to. The plan was judged against the page as it is now, by position; the
//!   engine's self-heal aims an id at the element the agent last read there. When the two differ (the page changed
//!   since the agent's read, so the id now names another element than the field judged), that entry is not written
//!   and is reported, rather than its value going into a field it was not judged for.
//!
//! Then each field goes through the engine's own single-field fill (`Action::SetValue`, what `browser_fill` and
//! `browser_select_option` send), one `act` per field, so the approval rules, the secret guard, the budgets, the stop
//! key, the audit log and the read-back apply to every field exactly as they do to a lone call. Unlike `run_steps`, a
//! field the page does not keep (it reverts or rewrites the value), one it refuses, or an option that is not there is
//! recorded and the next field is filled. What stops the run is anything that is about the page or the session rather
//! than the field: the page moved, the field vanished, a dialog opened (the engine answers `not_found` or `conflict`),
//! a stop, an empty budget, a policy refusal, a timeout. Nothing is ever submitted and no key is pressed.
//!
//! The form is read once more after the run (and that one read is also `return_state`'s), and every field reported
//! committed is checked against it: a later fill or the page's own script can clear an earlier field (a country
//! select that resets the postcode), and such a field is reported as not kept, not as committed.
use crate::backend::Backend;
use crate::browser_tools::{form_view, why, FormView};
use crate::selector_wait;
use crate::tools::{args, explain, ToolResult};
use deskhand_core::{parse_path, quote, token, Action, ElementId, ErrorCode, FormField, PlanVerdict};
use serde::Deserialize;
use serde_json::Value;

/// The most entries one call takes.
pub(crate) const MAX_ENTRIES: usize = 40;
/// The most fields that did not commit listed one per line; the rest are counted.
const MAX_LISTED: usize = 10;
/// The longest text one field takes (the browser's own limit for a fill).
const MAX_TEXT: usize = 100_000;

/// The arguments as the tool list describes them: `entries` of `{id, value}`, `value` a string, a boolean or a list of
/// strings, and nothing else (`text` is the single fill's word, not an entry's).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    value: Value,
}

/// Unknown top-level keys are refused too (a misspelled `return_state` is not silently ignored), as an entry's are.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchArgs { app: String, entries: Vec<Entry>, return_state: Option<bool>,
    /// `wait_for_selector` and `wait_timeout_ms` are checked by `selector_wait::parse` from the call itself; here they only have to be allowed.
    #[serde(rename = "wait_for_selector")] _wait_for_selector: Option<Value>, #[serde(rename = "wait_timeout_ms")] _wait_timeout_ms: Option<Value> }

/// One field the plan will fill.
struct Fill {
    /// Where the entry is in the call (the answer lists in that order).
    at: usize,
    /// The element the value goes to: the entry's own id, or for a radio given by its option, that option's radio.
    target: String,
    /// The value as the engine's fill takes it (`true`/`false`, a label, a JSON list for a multiple select).
    value: String,
    /// Where the field is now: `target`, unless self-heal followed it to another position during the run.
    pos: String,
}

/// What became of an entry that was not committed.
struct Miss {
    at: usize,
    reason: String,
    tried: bool,
    /// The engine refused it as a field it does not write (which may be a secret).
    refused: bool,
}

fn miss(at: usize, reason: impl Into<String>, tried: bool) -> Miss { Miss { at, reason: reason.into(), tried, refused: false } }

/// Whether this call is a batch (`entries` given). The caller sends it here; a single fill stays as it was.
pub(crate) fn is_batch(arguments: &Value) -> bool { arguments.get("entries").is_some() }

pub(crate) fn run<B: Backend>(b: &mut B, arguments: &Value) -> ToolResult {
    if arguments.get("id").is_some() || arguments.get("text").is_some() {
        return ToolResult::err("error: invalid_input: give `id` and `text` for one field, or `entries` for several, not both. Nothing was changed".into());
    }
    let a: BatchArgs = match args(arguments) { Ok(a) => a, Err(e) => return ToolResult::err(format!("{}. Nothing was changed", e.text)) };
    if a.entries.is_empty() || a.entries.len() > MAX_ENTRIES {
        return ToolResult::err(format!("error: invalid_input: `entries` is 1 to {MAX_ENTRIES} fields (got {}). Nothing was changed", a.entries.len()));
    }
    let app = a.app.as_str();
    let return_state = a.return_state == Some(true);
    let wait = match selector_wait::parse(arguments) { Ok(w) => w, Err(e) => return e };
    let before = match form_view(b, app, false) { Ok(v) => v, Err(e) => return e };
    // the names the model knows the fields by; something that is not a position at all is shown as given, not named
    let names: Vec<String> = a.entries.iter().map(|e| if parse_path(&e.id).is_some() { b.refs().name(app, &e.id) } else { token(&e.id) }).collect();

    // ---- the plan: every entry judged against the page as it is now, before anything changes ----
    let mut problems = vec![];
    let mut fills: Vec<Fill> = vec![];
    let mut misses: Vec<Miss> = vec![];
    let mut taken: Vec<String> = vec![]; // elements an entry names or sets
    let mut groups: Vec<(Option<String>, String)> = vec![]; // radio groups an entry chooses in: (form, name)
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
        if let Some(why) = set_aside(f) { misses.push(miss(at, why, false)); continue; }
        match value_for(f, &e.value, &before) {
            Ok(Ok((target, value))) => {
                if target != f.id && taken.contains(&target) { problems.push(format!("{name} chooses an option another entry also names")); continue; }
                if let Some(g) = group_of(f) {
                    if groups.contains(&g) { problems.push(format!("{name} chooses in a radio group another entry already chooses in")); continue; }
                    groups.push(g);
                }
                taken.push(target.clone());
                fills.push(Fill { at, pos: target.clone(), target, value });
            }
            Ok(Err(why)) => misses.push(miss(at, why, false)),
            Err(bad) => problems.push(format!("{name} {bad}")),
        }
    }
    if !problems.is_empty() {
        let n = problems.len();
        let mut text = format!("error: invalid_input: the plan was refused and nothing was changed: {}", problems.into_iter().take(MAX_LISTED).collect::<Vec<_>>().join("; "));
        if n > MAX_LISTED { text.push_str(&format!("; and {} more", n - MAX_LISTED)); }
        return ToolResult::err(text);
    }

    // NOTE the limit of the guarantee: "never half-run" holds only up to this dry run. An approval that is needed only
    // at write time (one that lapsed between here and the write, or a redirect mid-run to a site that asks) stops the
    // run at that field, and the fields before it are already written: the answer then lists what was kept.
    // ---- every fill dry-run before the first is written: an `ask` rule on any refuses the whole batch, and an id
    // self-heal would aim at another element than the field judged is set aside ----
    let mut asked = vec![];
    let mut run_list: Vec<Fill> = Vec::with_capacity(fills.len());
    for f in fills {
        match b.plan(app, &Action::SetValue(ElementId(f.target.clone()), f.value.clone())) {
            Ok(p) if p.verdict == PlanVerdict::WouldAsk => asked.push(f.at),
            Ok(p) if p.healed_to.as_deref().is_some_and(|to| to != f.target) => {
                misses.push(miss(f.at, "the page changed since you read it, and this id now names another element than the field it was judged as: not written. Read browser_form_snapshot again and fill it by the id it gives", false));
            }
            Ok(p) if p.verdict == PlanVerdict::Refused && p.code.as_deref() == Some(ErrorCode::NotFound.as_str()) => {
                misses.push(miss(f.at, "the element you read there is gone or can no longer be told from others like it: not written. Read browser_form_snapshot again", false));
            }
            Ok(_) => run_list.push(f),
            // nothing can be said about approval or aim, so nothing is written
            Err(c) => {
                let detail = b.error_detail();
                let mut w = why(c, Some(app));
                if let Some(d) = detail { w.push_str(&format!(". Detail: {d}")); }
                return ToolResult::err(format!("{w}. The batch could not be checked before filling, so nothing was changed"));
            }
        }
    }
    if !asked.is_empty() {
        let list = asked.iter().map(|at| names[*at].clone()).collect::<Vec<_>>().join(", ");
        return ToolResult::err(format!("error: invalid_input: a rule asks a person to approve fills ({list}), so the batch cannot run and nothing was changed. Fill those fields one at a time with browser_fill (`id` and `text`); each is then asked about, and approved, on its own. The other fields can still go in one batch"));
    }
    let mut fills = run_list;

    // ---- each field through the engine's own fill; a field that does not take its value does not stop the rest ----
    let mut committed: Vec<usize> = vec![]; // indexes into `fills`
    let mut stop: Option<(usize, ErrorCode, String)> = None; // (index in `fills` it stopped at, code, why)
    for (i, f) in fills.iter_mut().enumerate() {
        let (target, value, at) = (f.target.clone(), f.value.clone(), f.at);
        match b.act(app, &Action::SetValue(ElementId(target.clone()), value.clone())) {
            Ok(o) => {
                // self-heal followed the field to where it is now: look there for it after the run
                if o.healed_from.is_some() {
                    if let Ok(p) = b.plan(app, &Action::SetValue(ElementId(target.clone()), value)) { if let Some(to) = p.healed_to { f.pos = to; } }
                }
                if o.verified { committed.push(i); } else { misses.push(miss(at, "the page did not confirm the value", true)); }
            }
            Err(c) => {
                let detail = b.error_detail();
                match c {
                    ErrorCode::VerifyFailed => misses.push(miss(at, "the page did not keep it (it reverted or rewrote the value)", true)),
                    ErrorCode::Unsupported => misses.push(Miss { at, reason: "the page refused it (a secret, read-only, disabled, or not a field the fill writes)".into(), tried: true, refused: true }),
                    ErrorCode::InvalidInput => misses.push(miss(at, if kind_of(&before, &target) == "select" { "no single enabled option by that label or value" } else { "the field does not take that value" }, true)),
                    ErrorCode::RiskyBlocked => misses.push(miss(at, "refused by the risky-action rule", true)),
                    _ => { stop = Some((i, c, detail.unwrap_or_default())); break; }
                }
            }
        }
    }
    let total = a.entries.len();

    // R6.3: a form that draws more once it is filled (a field that appears, a button that enables) is waited for, so that the one read
    // below, and `return_state`'s list, are of the page that is there then. Not after a stop: the steps after it will not be taken.
    let ready = match (&wait, stop.is_none()) { (Some(w), true) => Some(selector_wait::wait(b, app, w).line(w, true)), _ => None };
    // ---- the one read after the run: what the fields hold now (and return_state's list) ----
    let now = form_view(b, app, return_state);
    let same_page = matches!(&now, Ok(v) if v.url == before.url);
    // a field read back when it was filled, but that the page has since changed or removed, was not kept
    let mut kept: Vec<usize> = vec![];
    for &i in &committed {
        let f = &fills[i];
        let planned = field(&before, &f.target);
        match (&now, planned) {
            (Ok(v), Some(p)) if same_page => match holds(v, p, f) {
                Some(false) => misses.push(miss(f.at, "read back when it was filled, but the page has changed it since (a later fill or the page's own script)", true)),
                _ => kept.push(i),
            },
            _ => kept.push(i),
        }
    }
    let ok = kept.len() == total;
    // what the stop means for the field it stopped at, in one voice: nothing written, or perhaps written
    let stop_text = stop.as_ref().map(|(i, c, detail)| {
        let gone = matches!(&now, Ok(v) if field(v, &fills[*i].pos).is_none());
        stop_words(&now, &before, *c, detail, &names[fills[*i].at], app, gone)
    });

    let mut text = if ok {
        format!("{total} of {total} committed (each read back; nothing submitted)")
    } else {
        format!("{} of {total} committed (nothing submitted); not committed:", kept.len())
    };
    if ok && !same_page {
        // every field took its value, but the page is not there to say they are still in it
        text = match &now {
            Ok(v) => format!("{total} of {total} read back when filled (nothing submitted), but the page then moved to another address ({}): what was filled went with it", quote(&head(&v.url, 120))),
            Err(_) => format!("{total} of {total} read back when filled (nothing submitted); the page did not answer a read afterwards (a dialog may be open: browser_dialog), so they are not checked since"),
        };
    }
    if let Some((i, ..)) = &stop { misses.push(miss(fills[*i].at, "the run stopped here (below)", true)); }
    misses.sort_by_key(|m| m.at);
    for m in misses.iter().take(MAX_LISTED) {
        let e = &a.entries[m.at];
        let f = field(&before, &e.id);
        let label = f.map_or(String::new(), |f| if f.name.is_empty() { String::new() } else { format!(" {}", quote(&head(&f.name, 60))) });
        if m.tried {
            let fill = fills.iter().find(|x| x.at == m.at);
            let pos = fill.map_or(e.id.as_str(), |x| x.pos.as_str());
            let planned = fill.and_then(|x| field(&before, &x.target));
            let found = match &now { Ok(v) if same_page => found(v, pos, planned), Ok(_) => "(the page moved)".to_string(), Err(_) => "(not read)".to_string() };
            // never a value meant for a secret: one that was, or is now, or that the page refused (it may be one)
            // (a refusal is shown only when the read after the run has the same field there, and not as a secret: the fill
            // refuses what looks like one, and the list judges it the same way)
            let there = now.as_ref().ok().filter(|_| same_page).and_then(|v| field(v, pos));
            let secret = f.is_some_and(|f| f.secret) || there.is_some_and(|x| x.secret) || (m.refused && !matches!((there, planned), (Some(x), Some(p)) if same_field(x, p)));
            let wanted = if secret { "(not shown)".to_string() } else { shown_value(&e.value) };
            text.push_str(&format!("\n{}{label} wanted {wanted} found {found}: {}", names[m.at], m.reason));
        } else {
            text.push_str(&format!("\n{}{label} not attempted: {}", names[m.at], m.reason));
        }
    }
    if misses.len() > MAX_LISTED { text.push_str(&format!("\nand {} more not committed", misses.len() - MAX_LISTED)); }
    if let (Some((i, ..)), Some(words)) = (&stop, &stop_text) {
        let list = |v: Vec<usize>| if v.is_empty() { "none".to_string() } else { v.iter().map(|at| names[*at].clone()).collect::<Vec<_>>().join(", ") };
        let k: Vec<usize> = kept.iter().map(|&i| fills[i].at).collect();
        let untried: Vec<usize> = fills[i + 1..].iter().map(|f| f.at).collect();
        let kept_line = if same_page {
            format!("kept (read back when filled and still there now): {}", list(k))
        } else {
            format!("filled before the stop, not checked since ({}): {}", if now.is_ok() { "the page moved" } else { "the page did not answer" }, list(k))
        };
        text.push_str(&format!("\nstopped at {}: {words}\n{kept_line}\nnot tried: {}", names[fills[*i].at], list(untried)));
    }
    if let Some(line) = &ready { text.push_str(&format!("\n{line}")); }
    if return_state {
        match &now {
            Ok(v) => { text.push_str("\n\n"); text.push_str(&v.render()); }
            Err(e) => text.push_str(&format!("\n\n(no fresh read: {})", e.text)),
        }
    }
    if ok && same_page { ToolResult::ok(text) } else { ToolResult::err(text) }
}

/// Why the run stopped, and what that means for the field it stopped at. One instruction, never two that disagree: a
/// refusal that wrote nothing says so (and whether to try again is the refusal's own word); a failure after which the
/// field may or may not have been written says to look before filling it again.
fn stop_words(now: &Result<FormView, ToolResult>, before: &FormView, c: ErrorCode, detail: &str, name: &str, app: &str, gone: bool) -> String {
    let detail = if detail.is_empty() { String::new() } else { format!(" (detail: {detail})") };
    // (`ApprovalRequired` and `ApprovalExpired` take no detail: the engine's own is "repeat this exact call", which would
    // be a second, different instruction next to the one given here)
    match c {
        ErrorCode::NotFound | ErrorCode::Conflict => {
            let how = match now {
                Err(_) => "the page does not answer (a dialog may be open: browser_dialog)".to_string(),
                Ok(v) if v.url != before.url => format!("the page moved to another address ({})", quote(&head(&v.url, 120))),
                Ok(_) if gone => "the field is gone from the page".to_string(),
                Ok(_) if c == ErrorCode::Conflict => "a dialog is open or the page changed".to_string(),
                Ok(_) => "the page changed while it was being filled".to_string(),
            };
            format!("{how}. Nothing was written to {name}; read browser_form_snapshot again before filling what was not tried")
        }
        ErrorCode::ApprovalRequired => format!("a person must now approve the fill of {name}; it is held and nothing was written to it. Once they have approved it, fill {name} alone with browser_fill (the same `id` and `text`), then the fields not tried"),
        ErrorCode::ApprovalExpired => format!("the approval lapsed and nothing was written to {name}. Fill it alone with browser_fill to ask again"),
        ErrorCode::Timeout | ErrorCode::Unavailable => format!("{name} may or may not have been written ({}): check it with browser_form_snapshot before filling it again{detail}", c.as_str()),
        // refusals that wrote nothing: their own words say whether and when to try again
        ErrorCode::Stopped | ErrorCode::RateLimited | ErrorCode::PolicyBlocked | ErrorCode::Tainted | ErrorCode::ApprovalDenied | ErrorCode::UserActive
        | ErrorCode::ForegroundRequired | ErrorCode::Locked | ErrorCode::NoLease | ErrorCode::NoSession | ErrorCode::PermissionDenied => {
            format!("{}. Nothing was written to {name}{detail}", why(c, Some(app)).trim_start_matches("error: "))
        }
        // anything else: what it is, and look before filling again (it is not known whether it was written)
        _ => format!("{}; {name} may or may not have been written: check it with browser_form_snapshot before filling it again{detail}", explain(c, Some(app)).trim_start_matches("error: ")),
    }
}

/// The field of the list at this position, if the page has one there.
fn field<'a>(v: &'a FormView, id: &str) -> Option<&'a FormField> { v.fields.iter().map(|(_, f)| f).find(|f| f.id == id) }

fn kind_of<'a>(v: &'a FormView, id: &str) -> &'a str { field(v, id).map_or("", |f| f.kind.as_str()) }

/// A radio's group: its name within its form (two forms may each have a group of the same name). `None` for any other field.
fn group_of(f: &FormField) -> Option<(Option<String>, String)> {
    if f.kind != "radio" { return None; }
    f.group.as_ref().map(|g| (f.form.clone(), g.clone()))
}

/// Whether `now` is, as far as the list can tell, the same field as `planned` (its kind, label and radio option).
fn same_field(now: &FormField, planned: &FormField) -> bool {
    now.kind == planned.kind && now.name == planned.name && now.option == planned.option
}

/// Why a field is not filled at all, judged from the list alone: a secret, a read-only field, one the fill does not write.
fn set_aside(f: &FormField) -> Option<String> {
    if f.secret { return Some("a secret: ask the person to enter it (browser_request_credentials)".into()); }
    if !f.editable { return Some("read-only or disabled".into()); }
    f.unsupported.as_ref().map(|u| format!("not filled: {u}"))
}

/// The engine's value for a field, or why not. `Err` is a plan error (the value has the wrong shape for that kind of
/// field: the call is refused); `Ok(Err)` is a field set aside (a radio option that is not there). The shapes taken are
/// the tool list's: a string, a boolean, or a list of strings.
fn value_for(f: &FormField, v: &Value, page: &FormView) -> Result<Result<(String, String), String>, String> {
    let long = |s: &str| s.chars().count() > MAX_TEXT;
    let one = |s: String| if long(&s) { Err(format!("is longer than {MAX_TEXT} characters")) } else { Ok(Ok((f.id.clone(), s))) };
    if !matches!(v, Value::String(_) | Value::Bool(_) | Value::Array(_)) || matches!(v, Value::Array(l) if !l.iter().all(Value::is_string)) {
        return Err("has a `value` that is not text, true/false or a list of texts".into());
    }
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
                // the option of this radio's group whose label it is (a radio with no group is its own group); a group is a
                // name within one form
                let mine = group_of(f);
                let same = |x: &FormField| x.id != f.id && mine.is_some() && group_of(x) == mine;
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
            Value::Array(list) if !list.is_empty() && list.len() <= 100 => one(serde_json::to_string(list).unwrap_or_default()),
            Value::String(s) => one(serde_json::to_string(&[s]).unwrap_or_default()),
            _ => Err("is a multiple select: give a list of 1 to 100 option labels".into()),
        },
        "select" => match v {
            Value::String(s) => one(s.clone()),
            Value::Array(list) if list.len() == 1 => one(list[0].as_str().unwrap_or_default().to_string()),
            _ => Err("is a select that takes one option: give its label".into()),
        },
        _ => match v {
            Value::String(s) => one(s.clone()),
            _ => Err(format!("is a {} field: give its text", f.kind)),
        },
    }
}

/// Whether the field filled by `fill` holds now what was written: `Some(false)` when it does not, or is gone; `None` when
/// the list cannot tell (it moved out of sight of the list, or a long value is cut in it).
fn holds(now: &FormView, planned: &FormField, fill: &Fill) -> Option<bool> {
    let Some(f) = field(now, &fill.pos) else { return Some(false) };
    if !same_field(f, planned) || f.secret { return None; }
    let want = &fill.value;
    let pick = |o: &deskhand_core::FormOption, w: &str| squash(&o.label) == squash(w) || squash(&o.value) == squash(w) || o.label.trim().eq_ignore_ascii_case(w.trim());
    match f.kind.as_str() {
        "checkbox" => f.checked.map(|c| c == (want == "true")),
        "radio" => f.checked,
        "select" if f.multiple => {
            let wanted: Vec<String> = serde_json::from_str(want).ok()?;
            if f.options_cut.is_some() { return None; }
            let chosen: Vec<_> = f.options.iter().filter(|o| o.selected).collect();
            Some(chosen.len() == wanted.len() && wanted.iter().all(|w| chosen.iter().any(|o| pick(o, w))))
        }
        "select" => match f.options.iter().find(|o| o.selected) {
            Some(o) => Some(pick(o, want)),
            None if f.options_cut.is_some() => None,
            None => f.value.as_deref().map(|v| squash(v) == squash(want)),
        },
        _ => {
            let v = f.value.as_deref()?;
            // the list cuts a long value: compare what both start with
            if want.chars().count() >= 400 { let w: String = squash(want).chars().take(200).collect(); return Some(squash(v).starts_with(&w)); }
            Some(squash(v) == squash(want))
        }
    }
}

/// What a field holds now, for the answer. A secret's value is never shown (the list has none to show); a position that
/// now holds another field says so rather than show that field's value as this one's.
fn found(v: &FormView, pos: &str, planned: Option<&FormField>) -> String {
    match field(v, pos) {
        None => "(gone)".into(),
        Some(f) if f.secret => "(not shown)".into(),
        Some(f) if planned.is_some_and(|p| !same_field(f, p)) => "(another field is there now: read browser_form_snapshot again)".into(),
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

/// Text as the list can be compared with it: no white space and no characters a person cannot see (the daemon drops those
/// and joins runs of white space before it lists a value).
fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && !c.is_control() && !matches!(c, '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}')).collect()
}

/// The first `max` characters of `s`, marked when cut.
fn head(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}…", s.chars().take(max).collect::<String>()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(url: &str) -> Result<FormView, ToolResult> {
        Ok(FormView { title: String::new(), url: url.into(), fields: vec![], truncated: false, frames: 0, challenges: vec![] })
    }

    #[test]
    fn an_approval_stop_gives_one_retry_instruction_and_not_the_engines_own() {
        let engine = "repeat this exact call once approved; or repeat the call without an approval_id";
        let Ok(before) = view("https://a.test") else { unreachable!() };
        let now = view("https://a.test");
        for c in [ErrorCode::ApprovalRequired, ErrorCode::ApprovalExpired] {
            let t = stop_words(&now, &before, c, engine, "e2", "Chrome", false);
            assert!(t.contains("alone with browser_fill"), "{t}");
            assert_eq!(t.matches("browser_fill").count(), 1, "{t}");
            assert!(!t.to_lowercase().contains("repeat") && !t.contains("approval_id") && !t.contains("detail"), "{t}");
        }
    }
}
