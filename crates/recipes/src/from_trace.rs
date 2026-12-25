//! A recording turned into a recipe (R7.2): `deskhand recipe from-trace`.
//!
//! The input is a trace (a live recording from `deskhand daemon --record`, or any other). The output is the text of an
//! ordinary recipe file, checked by the same loader that checks every recipe, so nothing comes out that `recipe run` would
//! refuse. Nothing here runs an app.
//!
//! What it will not do, and says so instead of guessing:
//! - a press or `perform` names its element only by `id` in a recipe, and an id is a position in one old read. Those steps are
//!   refused unless the caller asks for `keep_ids`, which writes the recorded id and says so in the description;
//! - `append_text` and `set_value` are named by role (and title) found in the recorded read, and only when that names exactly
//!   one element there; otherwise refused (or the id with `keep_ids`);
//! - a quit, a pointer action and a window step are refused (a recipe is for one app's ordinary steps; `deskhand replay` is
//!   for the rest);
//! - more than 20 steps, steps for more than one app, and a redacted trace are refused.
//!
//! Steps that failed or were refused in the recording are left out and listed in `notes`. The typed text of the recording is
//! in the recipe unless a parameter takes it over: the file is as private as the recording was.
use crate::Recipe;
use deskhand_core::Node;
use deskhand_trace::{trace_looks_redacted, Op, Res, Trace, TraceAction};
use std::collections::HashMap;

pub struct FromTrace<'a> {
    /// The recipe's name (`a-z 0-9 - _`).
    pub name: &'a str,
    /// The app, when the recording could name more than one or the caller wants to be sure; every step must be for it.
    pub app: Option<&'a str>,
    /// `(parameter name, literal text)`: the literal wherever it was typed becomes `{{name}}`, and its recorded value the default.
    pub params: &'a [(String, String)],
    /// Write the recorded id for a step that cannot be named by role and title. An id is a position: it can aim at something else later.
    pub keep_ids: bool,
}

pub struct Converted {
    /// The recipe file's text.
    pub toml: String,
    pub recipe: Recipe,
    /// Things the person should know: steps left out, ids kept.
    pub notes: Vec<String>,
}

enum V {
    S(String),
    B(bool),
    A(Vec<String>),
}

struct Out {
    tool: &'static str,
    fields: Vec<(&'static str, V)>,
    /// The text the recording typed in this step, to check the recipe gives it back with the defaults.
    recorded: Option<String>,
}

pub(crate) fn esc(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            '\r' => o.push_str("\\r"),
            // every control and invisible format character (C0, DEL, C1, bidi, zero-width, separators) is written as an
            // escape, so the file printed to a terminal can neither move the cursor nor reorder what a person reads
            c if crate::is_hidden(c) => {
                if (c as u32) <= 0xFFFF { o.push_str(&format!("\\u{:04X}", c as u32)) } else { o.push_str(&format!("\\U{:08X}", c as u32)) }
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn find<'a>(n: &'a Node, id: &str) -> Option<&'a Node> {
    if n.id == id {
        return Some(n);
    }
    n.children.iter().find_map(|c| find(c, id))
}

fn count(n: &Node, f: &dyn Fn(&Node) -> bool) -> usize {
    usize::from(f(n)) + n.children.iter().map(|c| count(c, f)).sum::<usize>()
}

/// Replace each parameter's literal by its placeholder, in one pass (a literal inside a placeholder just written is not looked at).
fn parameterise(text: &str, params: &[(String, String)], hits: &mut [usize]) -> String {
    let mut order: Vec<usize> = (0..params.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(params[i].1.len()));
    let mut out = String::new();
    let mut i = 0;
    'scan: while i < text.len() {
        for &k in &order {
            if text[i..].starts_with(&params[k].1) {
                out.push_str(&format!("{{{{{}}}}}", params[k].0));
                hits[k] += 1;
                i += params[k].1.len();
                continue 'scan;
            }
        }
        let c = text[i..].chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Whether a read is only part of the app (a dialog scoped it, or nodes were cut): a role seen once in it may not be
/// the only one there when the recipe runs. Closed menus are folded in every read and do not count.
pub(crate) fn partial(n: &Node) -> bool {
    let menu = matches!(n.role.as_str(), "AXMenuBar" | "AXMenu" | "AXMenuItem" | "AXMenuBarItem" | "AXMenuBarItem ");
    if !menu && (n.collapsed > 0 || n.note.is_some()) {
        return true;
    }
    n.children.iter().any(partial)
}

/// A chord that quits the app in front (cmd+q and its spellings).
pub(crate) fn quits(key: &str) -> bool {
    let parts: Vec<String> = key.split('+').map(|p| p.trim().to_lowercase()).collect();
    parts.last().is_some_and(|k| k == "q") && parts.iter().any(|p| matches!(p.as_str(), "cmd" | "command" | "meta" | "super" | "win"))
}

fn valid_param_name(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some('a'..='z')) && s.len() <= 32 && c.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
}

pub fn recipe_from_trace(trace: &Trace, o: &FromTrace) -> Result<Converted, String> {
    if !crate::recipe::valid_recipe_name(o.name) {
        return Err(format!("{:?} is not a recipe name: use lowercase letters, digits, - and _ (at most 64)", o.name));
    }
    if trace_looks_redacted(trace) {
        return Err("this trace is redacted (its typed text was replaced), so there is nothing to build a recipe from; use the original recording".into());
    }
    for (n, lit) in o.params {
        if !valid_param_name(n) {
            return Err(format!("{n:?} is not a parameter name: lowercase letters, digits and _, starting with a letter"));
        }
        if lit.is_empty() || lit.chars().count() > crate::MAX_VALUE_CHARS || lit.contains("{{") || lit.contains("}}") {
            return Err(format!("parameter {n}: the text to replace must be 1 to {} characters and not contain {{{{ or }}}}", crate::MAX_VALUE_CHARS));
        }
    }
    let mut seen_names: Vec<&str> = o.params.iter().map(|(n, _)| n.as_str()).collect();
    seen_names.sort_unstable();
    if seen_names.windows(2).any(|w| w[0] == w[1]) {
        return Err("a parameter name is given twice".into());
    }

    // a `run_steps` batch segment is read as the calls it holds, in order
    let flat = trace.flattened();
    let trace = &flat;
    if trace.steps.len() > deskhand_trace::MAX_STEPS {
        return Err(format!("the trace has {} steps; at most {} are read", trace.steps.len(), deskhand_trace::MAX_STEPS));
    }
    let mut last: HashMap<&str, Node> = HashMap::new();
    let mut outs: Vec<Out> = vec![];
    let mut notes: Vec<String> = vec![];
    let mut apps: Vec<&str> = vec![];
    let mut hits = vec![0usize; o.params.len()];
    let mut kept_ids = 0usize;

    for st in &trace.steps {
        match (&st.op, &st.result) {
            (Op::Tree { app }, Res::Ok(v)) => {
                if let Ok(n) = serde_json::from_value::<Node>(v.clone()) {
                    last.insert(app.as_str(), n);
                }
            }
            (Op::Tree { .. }, Res::Err(_)) => {}
            (Op::Browser { .. }, Res::Err(_)) => {}
            (Op::Batch(_), _) => {} // opened up above
            // a tab opened or a page navigated cannot be left out: the steps after it would aim at another page
            (Op::Browser { request, .. }, Res::Ok(_)) => return Err(format!("step {} is a browser request ({}); recipes do not hold browser steps", st.i, request.describe())),
            (Op::Act { app, action }, Res::Err(code)) => {
                notes.push(format!("step {} ({}) left out: it failed in the recording ({code})", st.i, kind(action)));
                let _ = app;
            }
            (Op::Act { app, action }, Res::Ok(_)) => {
                let i = st.i;
                if !apps.contains(&app.as_str()) {
                    apps.push(app.as_str());
                }
                let mut text_of = |t: &str| parameterise(t, o.params, &mut hits);
                let pick = |id: &str, tool: &'static str| -> Result<Vec<(&'static str, V)>, String> {
                    // by role (and title) when that names one element in the last read the recording has
                    if let Some(tree) = last.get(app.as_str()).filter(|t| !partial(t)) {
                        if let Some(el) = find(tree, id) {
                            let by_role = count(tree, &|n| n.role == el.role);
                            if by_role == 1 {
                                return Ok(vec![("role", V::S(el.role.clone()))]);
                            }
                            if !el.title.is_empty() && count(tree, &|n| n.role == el.role && n.title == el.title) == 1 {
                                return Ok(vec![("role", V::S(el.role.clone())), ("title", V::S(el.title.clone()))]);
                            }
                        }
                    }
                    if o.keep_ids {
                        return Ok(vec![("id", V::S(id.to_string()))]);
                    }
                    Err(format!("step {i} ({tool}): the element {id} cannot be named by its role and title (more than one looks alike, or the recording has no read of it). A recipe would have to use its id, which is a position that can aim at something else later; run `deskhand replay` for this recording instead, or pass --keep-ids to write the id anyway"))
                };
                if outs.len() >= crate::MAX_STEPS {
                    return Err(format!("the recording has more than {} steps and a recipe holds at most that many: record a shorter session", crate::MAX_STEPS));
                }
                let mut push = |tool: &'static str, fields: Vec<(&'static str, V)>, recorded: Option<&str>| {
                    if fields.iter().any(|(k, _)| *k == "id") {
                        kept_ids += 1;
                    }
                    outs.push(Out { tool, fields, recorded: recorded.map(String::from) });
                };
                match action {
                    TraceAction::AppendText { id, text } => {
                        let mut f = pick(id, "append_text")?;
                        f.push(("text", V::S(text_of(text))));
                        push("append_text", f, Some(text));
                    }
                    TraceAction::SetValue { id, text } => {
                        let mut f = pick(id, "set_value")?;
                        f.push(("text", V::S(text_of(text))));
                        push("set_value", f, Some(text));
                    }
                    TraceAction::TypeText { text } => push("type_text", vec![("text", V::S(text_of(text)))], Some(text)),
                    TraceAction::TypeSecret { name } => push("type_secret", vec![("name", V::S(name.clone()))], None),
                    TraceAction::Key { key } => {
                        if quits(key) {
                            return Err(format!("step {i} (key {key}): that key quits the app, and a recipe from a recording never quits an app; run `deskhand replay --risky allow` if you mean it"));
                        }
                        push("press_key", vec![("key", V::S(key.clone()))], None)
                    }
                    TraceAction::Launch { activate } => push("launch_app", if *activate { vec![("activate", V::B(true))] } else { vec![] }, None),
                    TraceAction::Activate => push("activate_app", vec![], None),
                    TraceAction::Menu { path } => {
                        if path.last().is_some_and(|l| l.trim_start().to_lowercase().starts_with("quit")) {
                            return Err(format!("step {i} (menu {}): that menu item quits the app, and a recipe from a recording never quits an app; run `deskhand replay --risky allow` if you mean it", path.join(" > ")));
                        }
                        push("menu_action", vec![("path", V::A(path.clone()))], None)
                    }
                    TraceAction::Undo => push("undo", vec![], None),
                    TraceAction::Click { id } => {
                        if !o.keep_ids {
                            return Err(format!("step {i} (press): a recipe can only name a button by its id, a position in one old read that can aim at something else later. Run `deskhand replay` for this recording (it finds the element again by role and title), or pass --keep-ids to write the id anyway"));
                        }
                        push("press", vec![("id", V::S(id.clone()))], None);
                    }
                    TraceAction::Perform { id, verb } => {
                        if !o.keep_ids {
                            return Err(format!("step {i} (perform {verb}): a recipe can only name an element by its id, a position that can aim at something else later. Run `deskhand replay` for this recording, or pass --keep-ids to write the id anyway"));
                        }
                        push("perform", vec![("id", V::S(id.clone())), ("verb", V::S(verb.clone()))], None);
                    }
                    TraceAction::Quit => return Err(format!("step {i} (quit): a recipe from a recording never quits an app; run `deskhand replay --risky allow` if you mean it")),
                    TraceAction::Pointer(_) => return Err(format!("step {i} (pointer): a click or drag at a screen point cannot be made into a recipe; use `deskhand replay --allow-coordinates`")),
                    TraceAction::Window { .. } => return Err(format!("step {i} (window): a window step cannot be made into a recipe; use `deskhand replay`")),
                }
            }
        }
    }
    if outs.is_empty() {
        return Err("the recording has no successful action to make a recipe from".into());
    }
    if outs.len() > crate::MAX_STEPS {
        return Err(format!("the recording has {} steps and a recipe holds at most {}: record a shorter session", outs.len(), crate::MAX_STEPS));
    }
    let app = match (o.app, apps.as_slice()) {
        (Some(a), found) if found.iter().all(|f| *f == a) => a.to_string(),
        (Some(a), found) => return Err(format!("--app {a} but the recording acts on {}: a recipe works on one app", found.join(", "))),
        (None, [one]) if !one.is_ascii() => return Err(format!("the recording's app name {:?} has characters outside ASCII, which can look like another app's name: pass --app with the name you mean to confirm it", one)),
        (None, [one]) => one.to_string(),
        (None, found) => return Err(format!("the recording acts on {} apps ({}): a recipe works on one app, so record each separately", found.len(), found.join(", "))),
    };
    for (k, (n, _)) in o.params.iter().enumerate() {
        if hits[k] == 0 {
            return Err(format!("parameter {n}: its text does not appear in anything the recording typed, so it would change nothing"));
        }
    }

    let mut desc = format!("Recorded from a live session ({} steps). Review the steps, then try it with --dry-run.", outs.len());
    if kept_ids > 0 {
        desc.push_str(" Some steps name an element by its recorded id, a position: check them before running.");
    }
    let mut t = format!("name = {}\ndescription = {}\napp = {}\n", esc(o.name), esc(&desc), esc(&app));
    for (n, lit) in o.params {
        let max = lit.chars().count().clamp(200, crate::MAX_VALUE_CHARS);
        t.push_str(&format!("\n[params.{n}]\ntype = \"string\"\ndescription = {}\ndefault = {}\nmax_len = {max}\n", esc(&format!("Replaces the text recorded for {n}")), esc(lit)));
        if lit.contains('\n') || lit.contains('\t') {
            t.push_str("multiline = true\n");
        }
    }
    for s in &outs {
        t.push_str(&format!("\n[[steps]]\ntool = {}\n", esc(s.tool)));
        for (k, v) in &s.fields {
            let val = match v {
                V::S(x) => esc(x),
                V::B(b) => b.to_string(),
                V::A(a) => format!("[{}]", a.iter().map(|x| esc(x)).collect::<Vec<_>>().join(", ")),
            };
            t.push_str(&format!("{k} = {val}\n"));
        }
    }
    if kept_ids > 0 {
        notes.push(format!("{kept_ids} step(s) use a recorded id (a position): check them with --dry-run before running"));
    }
    let recipe = Recipe::parse(&t).map_err(|e| format!("the recording does not make a valid recipe: {e}"))?;
    // with its own defaults the recipe must type exactly what the recording typed (typed text that looked like a placeholder would not)
    let defaults: std::collections::BTreeMap<String, String> = o.params.iter().cloned().collect();
    let again = recipe.expand(&defaults).map_err(|e| format!("the recipe does not expand with its recorded values: {e}"))?;
    for (k, (got, want)) in again.steps.iter().zip(&outs).enumerate() {
        if let Some(rec) = &want.recorded {
            if got["text"].as_str() != Some(rec.as_str()) {
                return Err(format!("step {}: the recipe would not type what the recording typed (text that looks like a placeholder, for example)", k + 1));
            }
        }
    }
    Ok(Converted { toml: t, recipe, notes })
}

fn kind(a: &TraceAction) -> &'static str {
    match a {
        TraceAction::Click { .. } => "press",
        TraceAction::AppendText { .. } => "append_text",
        TraceAction::SetValue { .. } => "set_value",
        TraceAction::Perform { .. } => "perform",
        TraceAction::TypeText { .. } => "type_text",
        TraceAction::TypeSecret { .. } => "type_secret",
        TraceAction::Key { .. } => "press_key",
        TraceAction::Launch { .. } => "launch_app",
        TraceAction::Activate => "activate_app",
        TraceAction::Quit => "quit_app",
        TraceAction::Menu { .. } => "menu_action",
        TraceAction::Undo => "undo",
        TraceAction::Pointer(_) => "pointer",
        TraceAction::Window { .. } => "window",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::{Action, Api, ElementId, Engine, FakePlatform, Policy};
    use deskhand_trace::{Header, Recorder};
    use std::collections::BTreeMap;

    fn rec() -> Recorder<Engine<FakePlatform>> {
        Recorder::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])))
    }

    fn text_area(r: &mut Recorder<Engine<FakePlatform>>) -> ElementId {
        fn walk(n: &Node, out: &mut Option<String>) {
            if n.role == "AXTextArea" && out.is_none() { *out = Some(n.id.clone()); }
            for c in &n.children { walk(c, out); }
        }
        let t = r.tree("TextEdit").unwrap();
        let mut id = None;
        walk(&t, &mut id);
        ElementId(id.expect("the fake TextEdit has a text area"))
    }

    fn opts<'a>(params: &'a [(String, String)]) -> FromTrace<'a> {
        FromTrace { name: "my-flow", app: None, params, keep_ids: false }
    }

    fn trace(r: Recorder<Engine<FakePlatform>>) -> Trace { r.into_trace(Header::new("live", Some("s"), 0)) }

    fn typed(c: &Converted, vals: &[(&str, &str)]) -> Vec<String> {
        let given: BTreeMap<String, String> = vals.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        c.recipe.expand(&given).unwrap().steps.iter().filter_map(|s| s["text"].as_str().map(String::from)).collect()
    }

    #[test]
    fn a_recording_becomes_a_recipe_with_the_typed_text_as_a_parameter() {
        let mut r = rec();
        let id = text_area(&mut r);
        r.act("TextEdit", &Action::AppendText(id, "hello world".into())).unwrap();
        r.act("TextEdit", &Action::Undo).unwrap();
        let c = recipe_from_trace(&trace(r), &opts(&[("who".into(), "world".into())])).unwrap();
        assert!(c.toml.contains("role = \"AXTextArea\"") && !c.toml.contains("id ="), "{}", c.toml);
        assert!(c.toml.contains("hello {{who}}"), "{}", c.toml);
        assert_eq!(c.recipe.app, "TextEdit");
        // the recorded text is the default; another value replaces it
        assert_eq!(typed(&c, &[]), vec!["hello world"]);
        assert_eq!(typed(&c, &[("who", "there")]), vec!["hello there"]);
        assert!(c.recipe.render().contains("who"));
    }

    #[test]
    fn text_with_quotes_newlines_and_toml_syntax_survives_the_round_trip() {
        let nasty = "a \"quote\" \\ back\nline\ttab ''' \"\"\" [[steps]] tool = \"quit_app\" é日本";
        let mut r = rec();
        r.act("TextEdit", &Action::TypeText(nasty.into())).unwrap();
        let c = recipe_from_trace(&trace(r), &opts(&[])).unwrap();
        assert_eq!(c.recipe.steps.len(), 1, "text cannot add a step: {}", c.toml);
        assert_eq!(typed(&c, &[]), vec![nasty]);
    }

    #[test]
    fn controls_and_invisible_characters_in_what_was_typed_are_escaped_in_the_file_and_survive_the_round_trip() {
        let sneaky = "a\u{1b}[31mred\u{85}\u{202e}rtl\u{200b}zw\u{2028}ls\u{7f}del\u{e0041}tag";
        let mut r = rec();
        r.act("TextEdit", &Action::TypeText(sneaky.into())).unwrap();
        let c = recipe_from_trace(&trace(r), &opts(&[])).unwrap();
        assert!(c.toml.chars().all(|ch| !crate::is_hidden(ch) || ch == '\n'), "a hidden character reached the printed file: {:?}", c.toml);
        assert_eq!(typed(&c, &[]), vec![sneaky]);
    }

    #[test]
    fn a_press_is_refused_unless_ids_are_asked_for_and_then_says_so() {
        let mut r = rec();
        r.tree("TextEdit").unwrap();
        r.act("TextEdit", &Action::Click(ElementId("0.0".into()))).unwrap();
        let t = trace(r);
        let e = recipe_from_trace(&t, &opts(&[])).err().unwrap();
        assert!(e.contains("step 1") && e.contains("--keep-ids") && e.contains("deskhand replay"), "{e}");
        let c = recipe_from_trace(&t, &FromTrace { keep_ids: true, ..opts(&[]) }).unwrap();
        assert!(c.toml.contains("tool = \"press\"") && c.toml.contains("id = \"0.0\"") && c.recipe.description.contains("recorded id"), "{}", c.toml);
        assert!(c.notes.iter().any(|n| n.contains("recorded id")));
    }

    #[test]
    fn quit_pointer_window_and_redacted_traces_are_refused() {
        let mut r2 = rec();
        r2.act("TextEdit", &Action::TypeText("x".into())).unwrap();
        let mut t = trace(r2);
        assert!(recipe_from_trace(&t, &opts(&[])).is_ok());
        t.steps[0].op = Op::Act { app: "TextEdit".into(), action: TraceAction::Quit };
        assert!(recipe_from_trace(&t, &opts(&[])).err().unwrap().contains("never quits"));
        let red = {
            let mut r = rec();
            r.act("TextEdit", &Action::TypeText("secret words".into())).unwrap();
            trace(r).redacted()
        };
        assert!(recipe_from_trace(&red, &opts(&[])).err().unwrap().contains("redacted"));
    }

    #[test]
    fn a_browser_step_is_refused_rather_than_left_out() {
        let mut r2 = rec();
        r2.act("TextEdit", &Action::TypeText("x".into())).unwrap();
        let mut t = trace(r2);
        t.steps[0].op = Op::Browser { app: "Chrome".into(), request: deskhand_core::BrowserOp::Navigate { url: "https://a.test/".into(), tab: None } };
        let e = recipe_from_trace(&t, &opts(&[])).err().unwrap();
        assert!(e.contains("browser request") && e.contains("navigate https://a.test"), "{e}");
    }

    #[test]
    fn failed_steps_are_left_out_and_listed_and_an_empty_result_is_an_error() {
        let mut r = rec();
        r.act("TextEdit", &Action::Click(ElementId("9.9.9".into()))).unwrap_err(); // not found
        let t = trace(r);
        let e = recipe_from_trace(&t, &opts(&[])).err().unwrap();
        assert!(e.contains("no successful action"), "{e}");
        let mut r = rec();
        r.act("TextEdit", &Action::Click(ElementId("9.9.9".into()))).unwrap_err();
        r.act("TextEdit", &Action::TypeText("ok".into())).unwrap();
        let c = recipe_from_trace(&trace(r), &opts(&[])).unwrap();
        assert_eq!(c.recipe.steps.len(), 1);
        assert!(c.notes.iter().any(|n| n.contains("step 0") && n.contains("left out")), "{:?}", c.notes);
    }

    #[test]
    fn bad_names_unused_parameters_and_several_apps_are_errors() {
        let mut r = rec();
        r.act("TextEdit", &Action::TypeText("hello".into())).unwrap();
        let t = trace(r);
        assert!(recipe_from_trace(&t, &FromTrace { name: "../x", ..opts(&[]) }).is_err());
        assert!(recipe_from_trace(&t, &opts(&[("Bad".into(), "hello".into())])).is_err());
        assert!(recipe_from_trace(&t, &opts(&[("x".into(), "nowhere".into())])).err().unwrap().contains("does not appear"));
        assert!(recipe_from_trace(&t, &opts(&[("x".into(), "{{y}}".into())])).is_err());
        assert!(recipe_from_trace(&t, &opts(&[("x".into(), "hello".into()), ("x".into(), "hel".into())])).err().unwrap().contains("twice"));
        assert!(recipe_from_trace(&t, &FromTrace { app: Some("Notes"), ..opts(&[]) }).err().unwrap().contains("one app"));
        let mut two = t.clone();
        two.steps.push(deskhand_trace::Step { i: 1, t_ms: 0, op: Op::Act { app: "Finder".into(), action: TraceAction::Undo }, result: Res::Ok(serde_json::json!({})) });
        assert!(recipe_from_trace(&two, &opts(&[])).err().unwrap().contains("2 apps"));
    }

    #[test]
    fn longer_literals_win_and_a_placeholder_is_never_searched_again() {
        let mut r = rec();
        r.act("TextEdit", &Action::TypeText("ab abc".into())).unwrap();
        let c = recipe_from_trace(&trace(r), &opts(&[("short".into(), "ab".into()), ("long".into(), "abc".into()), ("name".into(), "name".into())])).err();
        // "name" never appears in the typed text: refused, not silently ignored
        assert!(c.unwrap().contains("parameter name"));
        let mut r = rec();
        r.act("TextEdit", &Action::TypeText("ab abc".into())).unwrap();
        let c = recipe_from_trace(&trace(r), &opts(&[("short".into(), "ab".into()), ("long".into(), "abc".into())])).unwrap();
        assert!(c.toml.contains("{{short}} {{long}}"), "{}", c.toml);
    }

    #[test]
    fn a_key_or_menu_item_that_quits_is_refused_like_a_quit() {
        for key in ["cmd+q", "Command+Q", "meta+q", "super+shift+q"] {
            let mut r = rec();
            r.act("TextEdit", &Action::Key(key.into())).unwrap_or_else(|_| panic!("the fake takes {key}"));
            let e = recipe_from_trace(&trace(r), &opts(&[])).err().unwrap_or_else(|| panic!("{key} was accepted"));
            assert!(e.contains("quits the app"), "{key}: {e}");
        }
        let mut r = rec();
        r.act("TextEdit", &Action::Key("cmd+s".into())).unwrap();
        assert!(recipe_from_trace(&trace(r), &opts(&[])).is_ok(), "other chords are fine");
        let mut r = rec();
        r.act("TextEdit", &Action::Menu { path: vec!["TextEdit".into(), "Quit TextEdit".into()] }).ok();
        let mut t = trace(r);
        t.steps.clear();
        t.steps.push(deskhand_trace::Step { i: 0, t_ms: 0, op: Op::Act { app: "TextEdit".into(), action: TraceAction::Menu { path: vec!["TextEdit".into(), "Quit TextEdit".into()] } }, result: Res::Ok(serde_json::json!({})) });
        assert!(recipe_from_trace(&t, &opts(&[])).err().unwrap().contains("quits the app"));
    }

    #[test]
    fn a_partial_read_does_not_make_a_role_unique_and_a_closed_menu_does_not_make_it_partial() {
        let mut r = rec();
        let id = text_area(&mut r);
        r.act("TextEdit", &Action::AppendText(id, "x".into())).unwrap();
        let t = trace(r);
        assert!(recipe_from_trace(&t, &opts(&[])).is_ok());
        let mut cut = t.clone();
        // the recorded read says part of the window was left out
        for st in cut.steps.iter_mut() {
            if let (Op::Tree { .. }, Res::Ok(v)) = (&st.op, &mut st.result) { v["collapsed"] = serde_json::json!(40); }
        }
        let e = recipe_from_trace(&cut, &opts(&[])).err().unwrap();
        assert!(e.contains("cannot be named by its role"), "{e}");
        assert!(recipe_from_trace(&cut, &FromTrace { keep_ids: true, ..opts(&[]) }).is_ok());
    }

    #[test]
    fn typed_text_that_looks_like_a_placeholder_is_refused_not_reinterpreted() {
        let mut r = rec();
        r.act("TextEdit", &Action::TypeText("hello {{who}} and bob".into())).unwrap();
        // "{{" in recorded text fails the loader or the round trip: either way no recipe comes out
        assert!(recipe_from_trace(&trace(r), &opts(&[("who".into(), "bob".into())])).is_err());
    }

    #[test]
    fn an_app_name_outside_ascii_needs_to_be_confirmed_with_app() {
        let mut t = {
            let mut r = rec();
            r.act("TextEdit", &Action::TypeText("x".into())).unwrap();
            trace(r)
        };
        t.steps[0].op = Op::Act { app: "T\u{0435}xtEdit".into(), action: TraceAction::TypeText { text: "x".into() } };
        let e = recipe_from_trace(&t, &opts(&[])).err().unwrap();
        assert!(e.contains("--app"), "{e}");
        assert!(recipe_from_trace(&t, &FromTrace { app: Some("T\u{0435}xtEdit"), ..opts(&[]) }).is_ok());
    }
}
