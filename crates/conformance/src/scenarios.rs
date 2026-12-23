//! The scenarios. Each one reads like the behaviour it protects; none of them knows which backend it runs
//! on. Elements are found by role and title (never by a hard-coded id), because ids are positions and the
//! backends' fixtures differ in what they hold.
use crate::{ensure, ensure_eq, Backend, Caps, Check, Must, Ocr, Opts, Scenario, Subject, APP};
use deskhand_core::{parse_path, Action, CapResult, Capability, ElementId, ErrorCode, Node, Policy, Verb, WindowOp};
use std::collections::HashSet;

pub const ALL: &[Scenario] = &[
    Scenario { name: "read_tree_has_a_root_app_node", claim: "a read returns the app as the root, with windows below it and unique, well-formed ids", run: read_tree_has_a_root_app_node },
    Scenario { name: "ids_resolve_to_what_was_read", claim: "an id from a read acts on that element and no other", run: ids_resolve_to_what_was_read },
    Scenario { name: "press_a_button", claim: "a press is accepted, names its element, and is not claimed verified; pressing something with no action is refused where the backend knows", run: press_a_button },
    Scenario { name: "press_toggles_a_checkbox", claim: "a press flips a check box; the state is shown and the press verified exactly where the backend says so", run: press_toggles_a_checkbox },
    Scenario { name: "append_text", claim: "append is read back and verified (characters, not bytes), or unsupported; a non-text element is refused", run: append_text },
    Scenario { name: "set_value", claim: "set_value replaces and is verified, or is unsupported and changes nothing", run: set_value },
    Scenario { name: "input_beyond_the_tree", claim: "type_text, press_key and perform work where claimed and are unsupported elsewhere", run: input_beyond_the_tree },
    Scenario { name: "keys_are_safe_to_send", claim: "an unparseable chord is invalid_input; the system's own chords are never sent; a key needs the app in front exactly where the backend says, and is refused with nothing sent otherwise", run: keys_are_safe_to_send },
    Scenario { name: "launch_and_activate", claim: "launch_app and activate_app work where claimed (a bad name is refused, an unknown app is not_found) and are unsupported elsewhere", run: launch_and_activate },
    Scenario { name: "writes_that_do_not_stick_fail_verification", claim: "a write the app ignored is verify_failed, never a success", run: writes_that_do_not_stick_fail_verification },
    Scenario { name: "secure_fields_are_never_read_or_written", claim: "a password field has no value in the tree and refuses writes", run: secure_fields_are_never_read_or_written },
    Scenario { name: "stale_ids_self_heal", claim: "after the UI shifts, a stale id is redirected to the element it was, and says so", run: stale_ids_self_heal },
    Scenario { name: "policy_deny_blocks_reads_and_actions", claim: "a denied app (any spelling) cannot be read, acted on or listed; an allow-list admits only what it names", run: policy_deny_blocks_reads_and_actions },
    Scenario { name: "compact_view_hides_closed_menus", claim: "the compact view closes menus and counts what it hid; ids are the same in both views", run: compact_view_hides_closed_menus },
    Scenario { name: "dialog_scoping", claim: "an open modal dialog or sheet narrows the compact view to the dialog and the path to it, counts what it hid, and says so; the full view and the ids are unchanged", run: dialog_scoping },
    Scenario { name: "bounds_and_offscreen_pruning", claim: "nodes carry bounds; the compact view leaves out what is scrolled out of view and says how many, where claimed", run: bounds_and_offscreen_pruning },
    Scenario { name: "find_works_over_the_tree", claim: "title, value and role searches find the elements, with their place", run: find_works_over_the_tree },
    Scenario { name: "errors_use_the_documented_codes", claim: "unknown app, unknown id and malformed id are not_found / invalid_input, never a success or another code", run: errors_use_the_documented_codes },
    Scenario { name: "apps_diagnostics_and_metrics", claim: "the app is listed by a name a read accepts; doctor answers; the counters count what happened", run: apps_diagnostics_and_metrics },
    Scenario { name: "a_late_front_steal_is_seen_and_handled_by_the_focus_watch", claim: "an app that comes to the front after the action returned is counted as a late steal and named in the next result; with restore on and the person idle the front is handed back, and a change of front the person made is neither counted nor undone, where the backend watches the front; nothing is watched elsewhere", run: a_late_front_steal_is_seen_and_handled_by_the_focus_watch },
    Scenario { name: "window_management", claim: "windows are listed and moved, resized and closed with a read-back where claimed, an unknown window is not_found and a bad size invalid_input; unsupported (and nothing changed) elsewhere", run: window_management },
    Scenario { name: "ocr", claim: "ocr lists the texts of the window with boxes in screen points in reading order, duplicates merged and unsure ones dropped, under ids a press refuses; a denied app is policy_blocked; a missing recogniser is unavailable and says what to install; where the picture of a window cannot be taken yet it is unsupported and says why", run: ocr },
    Scenario { name: "window_raise_follows_the_foreground_rule", claim: "where a raise puts a window in front of other apps' windows (Windows, X11) it is refused with foreground_required, in the plan and in act, while its app is in the background, and other window operations are not; where it stays inside the app it works from the background", run: window_raise_follows_the_foreground_rule },
    Scenario { name: "window_ids_match_the_tree", claim: "every window list_windows names is the node with that id and title in read_tree, and an element read inside a window is in that window's scope (what a window lease checks), before and after a dialog opens; where windows cannot be listed, window_management checks the refusal", run: window_ids_match_the_tree },
];

fn id_of(t: &Node, role: &str, title: &str) -> Result<String, String> {
    t.find(role, Some(title)).map(|n| n.id.clone()).ok_or_else(|| format!("no {role} {title:?} in\n{}", t.render()))
}

fn value_of(t: &Node, role: &str, title: &str) -> Result<Option<String>, String> {
    t.find(role, Some(title)).map(|n| n.value.clone()).ok_or_else(|| format!("no {role} {title:?}"))
}

fn open(b: &dyn Backend) -> Box<dyn Subject> { b.subject(Opts::default()) }

fn click(id: &str) -> Action { Action::Click(ElementId(id.into())) }
fn append(id: &str, t: &str) -> Action { Action::AppendText(ElementId(id.into()), t.into()) }

fn all_nodes(t: &Node) -> Vec<&Node> {
    let mut out = vec![t];
    for c in &t.children { out.extend(all_nodes(c)); }
    out
}

pub fn read_tree_has_a_root_app_node(b: &dyn Backend) -> Check {
    let mut s = open(b);
    for menus in [true, false] {
        let t = s.tree_view(APP, menus).must("read the tree")?;
        ensure_eq!(t.role, "AXApplication", "the root of a read (menus={menus})");
        ensure_eq!(t.id, "", "the root's id");
        ensure_eq!(t.title, APP, "the root is the app");
        ensure!(t.children.iter().any(|c| c.role == "AXWindow" && c.title == "Main"), "a window below the app:\n{}", t.render());
        let mut seen = HashSet::new();
        for n in all_nodes(&t) {
            ensure!(parse_path(&n.id).is_some(), "id {:?} is not a path", n.id);
            ensure!(seen.insert(n.id.clone()), "id {:?} appears twice", n.id);
            ensure!(t.find_by_id(&n.id).is_some_and(|f| std::ptr::eq(f, n)), "find_by_id({:?}) does not lead back to the node", n.id);
        }
        for (role, title) in [("AXButton", "Save"), ("AXCheckBox", "Enable"), ("AXTextField", "Name"), ("AXTextArea", "Notes"), ("AXStaticText", "Status")] {
            ensure!(t.find(role, Some(title)).is_some(), "{role} {title:?} (the shared vocabulary) is missing:\n{}", t.render());
        }
    }
    Ok(())
}

pub fn ids_resolve_to_what_was_read(b: &dyn Backend) -> Check {
    let mut s = open(b);
    let t = s.tree(APP).must("read")?;
    let (name, notes, save) = (id_of(&t, "AXTextField", "Name")?, id_of(&t, "AXTextArea", "Notes")?, id_of(&t, "AXButton", "Save")?);
    ensure!(name != notes && notes != save, "three different elements have three different ids");
    let o = s.act(APP, &click(&save)).must("press Save by its id")?;
    ensure!(o.summary.contains(&save), "the outcome names the element it acted on ({}): {:?}", save, o.summary);
    if b.caps().append_text {
        s.act(APP, &append(&name, "Ada")).must("append to Name")?;
        let t = s.tree(APP).must("read again")?;
        ensure_eq!(value_of(&t, "AXTextField", "Name")?, Some("Ada".to_string()), "Name after the append");
        ensure_eq!(value_of(&t, "AXTextArea", "Notes")?, Some("héllo".to_string()), "Notes is not the element that was acted on");
        ensure_eq!(id_of(&t, "AXTextField", "Name")?, name, "ids are stable across reads of an unchanged UI");
    }
    Ok(())
}

pub fn press_a_button(b: &dyn Backend) -> Check {
    let mut s = open(b);
    let t = s.tree(APP).must("read")?;
    let o = s.act(APP, &click(&id_of(&t, "AXButton", "Save")?)).must("press Save")?;
    ensure!(!o.verified, "a button press has no generic read-back and must not claim one: {o:?}");
    let status = id_of(&t, "AXStaticText", "Status")?;
    let r = s.act(APP, &click(&status));
    if b.caps().refuses_inert_press {
        r.must_fail(ErrorCode::Unsupported, "pressing a label")?;
    } else {
        r.must("pressing a label (this backend accepts any press)")?;
    }
    Ok(())
}

pub fn press_toggles_a_checkbox(b: &dyn Backend) -> Check {
    let caps = b.caps();
    let mut s = open(b);
    let t = s.tree(APP).must("read")?;
    let id = id_of(&t, "AXCheckBox", "Enable")?;
    let shown = |t: &Node| value_of(t, "AXCheckBox", "Enable");
    ensure_eq!(shown(&t)?, caps.checkbox_state.then(|| "false".to_string()), "the check box's value before (checkbox_state={})", caps.checkbox_state);
    for (round, flipped) in [("first", "true"), ("second", "false")] {
        let o = s.act(APP, &click(&id)).must("press the check box")?;
        ensure_eq!(o.verified, caps.press_verified, "verified after the {round} press");
        let t = s.tree(APP).must("read after a press")?;
        ensure_eq!(shown(&t)?, caps.checkbox_state.then(|| flipped.to_string()), "the value after the {round} press");
    }
    Ok(())
}

pub fn append_text(b: &dyn Backend) -> Check {
    let mut s = open(b);
    let t = s.tree(APP).must("read")?;
    let notes = id_of(&t, "AXTextArea", "Notes")?;
    if b.caps().append_text {
        let o = s.act(APP, &append(&notes, "!")).must("append to Notes")?;
        ensure!(o.verified, "append reads back: {o:?}");
        ensure_eq!((o.before.as_deref(), o.after.as_deref()), (Some("héllo"), Some("héllo!")), "the diff (é is one character)");
        let t = s.tree(APP).must("read after")?;
        ensure_eq!(value_of(&t, "AXTextArea", "Notes")?, Some("héllo!".to_string()), "the value a fresh read shows");
    } else {
        s.act(APP, &append(&notes, "!")).must_fail(ErrorCode::Unsupported, "append where it is not supported")?;
    }
    for (role, title) in [("AXButton", "Save"), ("AXStaticText", "Status")] {
        let id = id_of(&t, role, title)?;
        s.act(APP, &append(&id, "x")).must_fail(ErrorCode::Unsupported, &format!("append to a {role}"))?;
    }
    Ok(())
}

pub fn set_value(b: &dyn Backend) -> Check {
    let mut s = open(b);
    let t = s.tree(APP).must("read")?;
    let notes = id_of(&t, "AXTextArea", "Notes")?;
    let set = Action::SetValue(ElementId(notes.clone()), "replaced".into());
    if b.caps().set_value {
        let o = s.act(APP, &set).must("set Notes")?;
        ensure!(o.verified, "set_value reads back: {o:?}");
        ensure_eq!(o.after.as_deref(), Some("replaced"), "the value after");
        let t = s.tree(APP).must("read after")?;
        ensure_eq!(value_of(&t, "AXTextArea", "Notes")?, Some("replaced".to_string()), "a fresh read");
        let save = Action::SetValue(ElementId(id_of(&t, "AXButton", "Save")?), "x".into());
        s.act(APP, &save).must_fail(ErrorCode::Unsupported, "set_value on a button")?;
    } else {
        s.act(APP, &set).must_fail(ErrorCode::Unsupported, "set_value where it is not supported")?;
        let t = s.tree(APP).must("read after")?;
        ensure_eq!(value_of(&t, "AXTextArea", "Notes")?, Some("héllo".to_string()), "an unsupported set_value changes nothing");
    }
    Ok(())
}

pub fn input_beyond_the_tree(b: &dyn Backend) -> Check {
    let Caps { type_text, key, perform, .. } = b.caps();
    let mut s = open(b);
    let t = s.tree(APP).must("read")?;
    let name = id_of(&t, "AXTextField", "Name")?;
    let r = s.act(APP, &Action::TypeText("hi".into()));
    if type_text { ensure!(r.must("type_text")?.verified, "typed text is read back where the caret's control can be read"); } else { r.must_fail(ErrorCode::Unsupported, "type_text")?; }
    let r = s.act(APP, &Action::Key("Return".into()));
    if key {
        r.must("press_key")?;
        s.act(APP, &Action::Key("not+a+key".into())).must_fail(ErrorCode::InvalidInput, "an unparseable chord")?;
    } else {
        r.must_fail(ErrorCode::Unsupported, "press_key")?;
    }
    let r = s.act(APP, &Action::Perform(ElementId(name), Verb::Focus));
    if perform { r.must("perform focus")?; } else { r.must_fail(ErrorCode::Unsupported, "perform")?; }
    Ok(())
}

pub fn keys_are_safe_to_send(b: &dyn Backend) -> Check {
    let caps = b.caps();
    let mut s = open(b);
    if !caps.key {
        // nothing is sent, and the refusal does not depend on the chord
        for k in ["Return", "cmd+a", "not+a+key"] { s.act(APP, &Action::Key(k.into())).must_fail(ErrorCode::Unsupported, &format!("press_key {k:?} where keys are not supported"))?; }
        return Ok(());
    }
    s.act(APP, &Action::Key("not+a+key".into())).must_fail(ErrorCode::InvalidInput, "an unparseable chord")?;
    let r = s.act(APP, &Action::Key("cmd+a".into()));
    if caps.system_chords_refused { r.must_fail(ErrorCode::Unsupported, "the system's own chord")?; } else { r.must("cmd+a (this backend sends it)")?; }
    s.act(APP, &Action::Key("Return".into())).must("a key to the app in front")?;
    s.put_in_background();
    let r = s.act(APP, &Action::Key("Return".into()));
    if caps.key_needs_front { r.must_fail(ErrorCode::ForegroundRequired, "a key to an app in the background")?; } else { r.must("a key to an app in the background (this backend delivers it)")?; }
    Ok(())
}

pub fn launch_and_activate(b: &dyn Backend) -> Check {
    let caps = b.caps();
    let mut s = open(b);
    let r = s.act(APP, &Action::Launch { activate: false });
    if caps.launch {
        let o = r.must("launch_app on the running fixture")?;
        ensure!(o.verified, "an app that is running is verified to be: {o:?}");
        ensure!(o.summary.contains(APP), "the result names the app: {:?}", o.summary);
        match s.act("-x", &Action::Launch { activate: false }) {
            Err(ErrorCode::InvalidInput | ErrorCode::NotFound) => {}
            other => return Err(format!("launch of an option-like name: expected invalid_input or not_found, got {other:?}")),
        }
    } else {
        r.must_fail(ErrorCode::Unsupported, "launch_app where it is not supported")?;
    }
    let r = s.act(APP, &Action::Activate);
    if caps.activate {
        s.put_in_background();
        let o = s.act(APP, &Action::Activate).must("activate_app from the background")?;
        ensure!(o.verified, "activation is read back from the front: {o:?}");
        r.must("activate_app")?;
        s.act("NoSuchApp", &Action::Activate).must_fail(ErrorCode::NotFound, "activate an unknown app")?;
    } else {
        r.must_fail(ErrorCode::Unsupported, "activate_app where it is not supported")?;
    }
    Ok(())
}

pub fn writes_that_do_not_stick_fail_verification(b: &dyn Backend) -> Check {
    let caps = b.caps();
    let mut s = b.subject(Opts { lossy_writes: true, ..Opts::default() });
    let t = s.tree(APP).must("read")?;
    let notes = id_of(&t, "AXTextArea", "Notes")?;
    let r = s.act(APP, &append(&notes, "x"));
    if caps.append_text { r.must_fail(ErrorCode::VerifyFailed, "an append the app ignored")?; } else { r.must_fail(ErrorCode::Unsupported, "append")?; }
    let r = s.act(APP, &Action::SetValue(ElementId(notes), "x".into()));
    if caps.set_value { r.must_fail(ErrorCode::VerifyFailed, "a set_value the app ignored")?; } else { r.must_fail(ErrorCode::Unsupported, "set_value")?; }
    let m = s.metrics().must("metrics")?;
    ensure!(m.verify_failures >= u64::from(caps.append_text) + u64::from(caps.set_value), "verify failures are counted: {m:?}");
    Ok(())
}

pub fn secure_fields_are_never_read_or_written(b: &dyn Backend) -> Check {
    let mut s = open(b);
    let t = s.tree(APP).must("read")?;
    if b.caps().secure_fields {
        let pw = t.find("AXTextField", Some("Password")).ok_or("the fixture has a Password field")?;
        ensure_eq!(pw.value, None, "a password's value in the tree");
        ensure!(!t.render().contains("s3cret"), "the secret appears in the rendered tree");
        s.act(APP, &append(&pw.id, "x")).must_fail(ErrorCode::Unsupported, "append to a password")?;
        s.act(APP, &Action::SetValue(ElementId(pw.id.clone()), "x".into())).must_fail(ErrorCode::Unsupported, "set_value on a password")?;
        let t = s.tree(APP).must("read after")?;
        ensure_eq!(value_of(&t, "AXTextField", "Password")?, None, "still nothing to read after the refused writes");
        ensure!(!t.render().contains("s3cret"), "the secret appears in the rendered tree after the refused writes");
    } else {
        // this backend does not recognise passwords, and its fixture has none to protect
        ensure!(t.find("AXTextField", Some("Password")).is_none(), "the fixture of a backend without secure fields has no password field");
    }
    Ok(())
}

pub fn stale_ids_self_heal(b: &dyn Backend) -> Check {
    if !b.caps().append_text { return Ok(()); }
    let mut s = b.subject(Opts { self_heal: true, ..Opts::default() });
    let before = s.tree_view(APP, false).must("read the compact view")?;
    let name = id_of(&before, "AXTextField", "Name")?;
    s.shift_ui();
    let o = s.act(APP, &append(&name, "Ada")).must("append through the stale id")?;
    ensure_eq!(o.healed_from.as_deref(), Some(name.as_str()), "the outcome says which id it was healed from");
    let after = s.tree_view(APP, false).must("read again")?;
    let moved = id_of(&after, "AXTextField", "Name")?;
    ensure!(moved != name, "the shift moved Name ({name} -> {moved}); without it this scenario proves nothing");
    ensure_eq!(value_of(&after, "AXTextField", "Name")?, Some("Ada".to_string()), "the element the id meant was written");
    ensure!(id_of(&after, "AXStaticText", "Banner").is_ok(), "the shift added the Banner");
    ensure_eq!(value_of(&after, "AXCheckBox", "Enable")?, b.caps().checkbox_state.then(|| "false".to_string()), "the element now at the old position was not touched");
    let m = s.metrics().must("metrics")?;
    ensure_eq!(m.heals, 1, "heals counted");
    Ok(())
}

pub fn policy_deny_blocks_reads_and_actions(b: &dyn Backend) -> Check {
    let mut s = open(b);
    let save = id_of(&s.tree(APP).must("read")?, "AXButton", "Save")?;
    // a deny written in another case still blocks (the system itself compares names that way)
    for denied in [APP, "fixture", "FIXTURE"] {
        let mut s = b.subject(Opts { policy: Policy::deny(vec![denied.into()]), ..Opts::default() });
        s.tree(APP).must_fail(ErrorCode::PolicyBlocked, &format!("read under deny {denied:?}"))?;
        s.tree_view(APP, false).must_fail(ErrorCode::PolicyBlocked, "compact read under deny")?;
        s.act(APP, &click(&save)).must_fail(ErrorCode::PolicyBlocked, "act under deny")?;
        let listed = s.apps().must("list apps")?;
        ensure!(!listed.iter().any(|a| a == APP), "a denied app is not offered: {listed:?}");
        ensure!(s.metrics().must("metrics")?.policy_blocks >= 3, "blocks are counted");
    }
    let mut s = b.subject(Opts { policy: Policy::allow_only(vec!["SomethingElse".into()]), ..Opts::default() });
    s.tree(APP).must_fail(ErrorCode::PolicyBlocked, "read outside an allow-list")?;
    let mut s = b.subject(Opts { policy: Policy::allow_only(vec![APP.into()]), ..Opts::default() });
    s.tree(APP).must("read inside an allow-list")?;
    let mut s = b.subject(Opts { policy: Policy::broken(), ..Opts::default() });
    s.tree(APP).must_fail(ErrorCode::PolicyBlocked, "read under a broken policy (fails closed)")?;
    Ok(())
}

pub fn compact_view_hides_closed_menus(b: &dyn Backend) -> Check {
    let mut s = open(b);
    let full = s.tree_view(APP, true).must("read with menus")?;
    let compact = s.tree_view(APP, false).must("read compact")?;
    ensure!(full.find("AXMenuItem", Some("Open")).is_some(), "the full view shows the menu's items:\n{}", full.render());
    ensure!(compact.find("AXMenuItem", Some("Open")).is_none(), "the compact view closes menus:\n{}", compact.render());
    let menu = compact.find_first_role("AXMenu").ok_or("the menu is still there, closed")?;
    ensure_eq!((menu.children.len(), menu.collapsed), (0, 1), "a closed menu keeps its place and counts what it hid");
    ensure!(compact.render().contains("(+1 hidden)"), "and says so: {}", compact.render());
    ensure!(compact.find("AXMenuItem", Some("File")).is_some(), "the menu's owner is still listed");
    for (role, title) in [("AXButton", "Save"), ("AXTextArea", "Notes")] {
        ensure_eq!(id_of(&compact, role, title)?, id_of(&full, role, title)?, "the id of {title} in both views");
    }
    Ok(())
}

pub fn dialog_scoping(b: &dyn Backend) -> Check {
    let mut s = open(b);
    s.open_dialog();
    let compact = s.tree_view(APP, false).must("read compact with a dialog open")?;
    let full = s.tree_view(APP, true).must("read full with a dialog open")?;
    ensure!(full.find("AXButton", Some("OK")).is_some() && full.find("AXButton", Some("Save")).is_some(), "the full view always shows everything:\n{}", full.render());
    ensure!(compact.find("AXButton", Some("OK")).is_some(), "the dialog is shown:\n{}", compact.render());
    if b.caps().dialog_scoping {
        ensure!(compact.find("AXButton", Some("Save")).is_none(), "the window under a sheet is hidden:\n{}", compact.render());
        ensure!(all_nodes(&compact).iter().any(|n| n.note.as_deref() == Some(deskhand_core::DIALOG_SCOPED_NOTE)), "and the dialog says what happened:\n{}", compact.render());
        ensure!(compact.render().contains("hidden)"), "and what it hid is counted, as `(+N hidden)`:\n{}", compact.render());
        ensure!(full.find("AXButton", Some("Save")).is_some() && !all_nodes(&full).iter().any(|n| n.note.is_some()), "the full view is not scoped and carries no note");
        ensure_eq!(id_of(&compact, "AXButton", "OK")?, id_of(&full, "AXButton", "OK")?, "ids are the same in both views");
        ensure_eq!(s.metrics().must("metrics")?.dialog_scoped, 1, "scoped reads are counted");
    } else {
        ensure!(compact.find("AXButton", Some("Save")).is_some(), "without sheets a dialog is just a window; the rest stays listed:\n{}", compact.render());
        ensure!(all_nodes(&compact).iter().all(|n| n.note.is_none()), "nothing was scoped");
    }
    Ok(())
}

pub fn bounds_and_offscreen_pruning(b: &dyn Backend) -> Check {
    let caps = b.caps();
    let mut s = open(b);
    let full = s.tree_view(APP, true).must("read full")?;
    let compact = s.tree_view(APP, false).must("read compact")?;
    let main = full.find("AXWindow", Some("Main")).ok_or("window")?;
    ensure_eq!(main.bounds.is_some(), caps.bounds, "the window carries bounds (bounds={})", caps.bounds);
    ensure!(full.find("AXStaticText", Some("Row scrolled away")).is_some(), "the full view never prunes:\n{}", full.render());
    ensure!(!full.render().contains("hidden"), "and has nothing to count");
    ensure!(compact.find("AXStaticText", Some("Row visible")).is_some(), "what is in view stays:\n{}", compact.render());
    let files = compact.find("AXScrollArea", Some("Files")).ok_or("the scroll area")?;
    if caps.offscreen_pruning {
        ensure!(compact.find("AXStaticText", Some("Row scrolled away")).is_none(), "a row scrolled out of view is left out:\n{}", compact.render());
        ensure_eq!(files.collapsed, 1, "and counted");
        ensure!(compact.render().contains("AXScrollArea \"Files\" (+1 hidden)"), "and the line says so:\n{}", compact.render());
        ensure_eq!(id_of(&compact, "AXStaticText", "Row visible")?, id_of(&full, "AXStaticText", "Row visible")?, "ids are positions in the full tree");
    } else {
        ensure!(compact.find("AXStaticText", Some("Row scrolled away")).is_some(), "a backend without pruning shows everything:\n{}", compact.render());
        ensure_eq!(files.collapsed, 0, "and counts nothing");
    }
    Ok(())
}

pub fn find_works_over_the_tree(b: &dyn Backend) -> Check {
    let mut s = open(b);
    let t = s.tree(APP).must("read")?;
    let (hits, extra) = t.search(Some("name"), None, 10);
    ensure!(hits.len() == 1 && extra == 0 && hits[0].0.role == "AXTextField", "a title search finds the Name field once: {:?}", hits.iter().map(|(n, _)| &n.title).collect::<Vec<_>>());
    ensure!(hits[0].1.contains("Main"), "and says where it is: {:?}", hits[0].1);
    let (hits, _) = t.search(Some("HÉLLO"), None, 10);
    ensure!(hits.iter().any(|(n, _)| n.title == "Notes"), "a value search ignores case and finds Notes");
    let (hits, _) = t.search(None, Some("AXButton"), 10);
    ensure!(hits.iter().any(|(n, _)| n.title == "Save"), "a role search finds the buttons");
    let (hits, extra) = t.search(None, Some("AXStaticText"), 1);
    ensure_eq!((hits.len(), extra >= 1), (1, true), "the limit is honoured and the rest counted");
    let (hits, _) = t.search(Some("save"), Some("button"), 10);
    ensure!(hits.iter().any(|(n, _)| n.title == "Save"), "a lowercase short role search finds Save");
    ensure!(t.suggest("Svae", Some("button"), 3).iter().any(|s| s == "Save"), "a near-miss suggests Save");
    Ok(())
}

pub fn errors_use_the_documented_codes(b: &dyn Backend) -> Check {
    let mut s = open(b);
    s.tree("NoSuchApp").must_fail(ErrorCode::NotFound, "read an unknown app")?;
    s.tree_view("NoSuchApp", false).must_fail(ErrorCode::NotFound, "compact read of an unknown app")?;
    s.act("NoSuchApp", &click("0.0")).must_fail(ErrorCode::NotFound, "act on an unknown app")?;
    s.act(APP, &click("0.99")).must_fail(ErrorCode::NotFound, "press an id that is not there")?;
    s.act(APP, &click("9.9.9")).must_fail(ErrorCode::NotFound, "press an id that is not there (deep)")?;
    // a malformed id is the caller's mistake; backends differ on whether they can tell it from a missing one
    for bad in ["a.b", "0..1", "-1"] {
        match s.act(APP, &click(bad)) {
            Err(ErrorCode::InvalidInput | ErrorCode::NotFound) => {}
            other => return Err(format!("press malformed id {bad:?}: expected invalid_input or not_found, got {other:?}")),
        }
    }
    // names are exact, not patterns
    for bad in ["fixture", "Fix", "Fixture ", ""] {
        s.tree(bad).must_fail(ErrorCode::NotFound, &format!("read app named {bad:?}"))?;
    }
    for code in [ErrorCode::NotFound, ErrorCode::InvalidInput, ErrorCode::Unsupported, ErrorCode::PolicyBlocked, ErrorCode::VerifyFailed] {
        ensure_eq!(ErrorCode::from_code(code.as_str()), Some(code), "{code} survives the wire spelling");
    }
    Ok(())
}

pub fn apps_diagnostics_and_metrics(b: &dyn Backend) -> Check {
    let mut s = open(b);
    let apps = s.apps().must("list apps")?;
    ensure!(apps.iter().any(|a| a == APP), "the fixture app is listed: {apps:?}");
    for a in &apps { s.tree(a).must(&format!("read {a:?}, a name the listing gave"))?; }
    let checks = s.diagnostics().must("doctor")?;
    ensure!(!checks.is_empty(), "doctor says something");
    let before = s.metrics().must("metrics")?;
    let t = s.tree(APP).must("read")?;
    s.tree_view(APP, false).must("read compact")?;
    s.act(APP, &click(&id_of(&t, "AXButton", "Save")?)).must("press")?;
    let after = s.metrics().must("metrics")?;
    ensure_eq!(after.reads - before.reads, 2, "reads counted");
    ensure!(after.platform_calls > before.platform_calls, "platform calls counted across the two reads");
    ensure_eq!(after.actions - before.actions, 1, "actions counted");
    ensure_eq!(after.unverified_actions - before.unverified_actions, 1, "a press with no read-back is counted as unverified");
    Ok(())
}

pub fn window_management(b: &dyn Backend) -> Check {
    let caps = b.caps();
    let mut s = open(b);
    let list = s.capability(&Capability::Windows { app: APP.into() });
    let move_to = |id: &str, x, y| Action::Window { id: id.into(), title: None, op: WindowOp::Move { x, y } };
    if !caps.window_management {
        list.must_fail(ErrorCode::Unsupported, "list_windows where it is not supported")?;
        s.act(APP, &move_to("0", 10, 10)).must_fail(ErrorCode::Unsupported, "manage_window where it is not supported")?;
        s.act(APP, &Action::Window { id: "0".into(), title: None, op: WindowOp::Close }).must_fail(ErrorCode::Unsupported, "closing a window where it is not supported")?;
        let p = s.plan(APP, &move_to("0", 10, 10)).must("a dry run of a window move")?;
        ensure_eq!((p.verdict, p.code.as_deref()), (deskhand_core::PlanVerdict::Refused, Some("unsupported")), "a dry run says unsupported, not that dry runs are");
        return Ok(());
    }
    let Ok(CapResult::Windows { windows }) = list else { return Err(format!("list_windows: expected windows, got {list:?}")) };
    let w = windows.first().ok_or("the fixture app lists no window")?;
    ensure!(w.bounds.is_some() && !w.title.is_empty() && !w.id.is_empty(), "a window has an id, a title and a place: {w:?}");
    let o = s.act(APP, &move_to(&w.id, 40, 60)).must("move a window")?;
    ensure!(o.verified, "a move is read back: {o:?}");
    let Ok(CapResult::Windows { windows: moved }) = s.capability(&Capability::Windows { app: APP.into() }) else { return Err("list_windows after a move".into()) };
    ensure_eq!(moved[0].bounds.map(|b| (b.x, b.y)), Some((40, 60)), "the window is where it was moved");
    let o = s.act(APP, &Action::Window { id: w.id.clone(), title: None, op: WindowOp::Resize { w: 300, h: 200 } }).must("resize a window")?;
    ensure!(o.verified, "a resize is read back: {o:?}");
    // minimize and restore, each read back, and a minimized window is not moved (refused before anything is written)
    let on = |op| Action::Window { id: w.id.clone(), title: None, op };
    let o = s.act(APP, &on(WindowOp::Minimize)).must("minimize a window")?;
    ensure!(o.verified, "a minimize is read back: {o:?}");
    let Ok(CapResult::Windows { windows: min }) = s.capability(&Capability::Windows { app: APP.into() }) else { return Err("list_windows after a minimize".into()) };
    ensure!(min[0].minimized && !min[0].on_screen, "the window says it is minimized and not on screen: {:?}", min[0]);
    s.act(APP, &move_to(&w.id, 5, 5)).must_fail(ErrorCode::Conflict, "move a minimized window")?;
    let o = s.act(APP, &on(WindowOp::Restore)).must("restore a window")?;
    ensure!(o.verified, "a restore is read back: {o:?}");
    let Ok(CapResult::Windows { windows: back }) = s.capability(&Capability::Windows { app: APP.into() }) else { return Err("list_windows after a restore".into()) };
    ensure!(!back[0].minimized, "the window is back: {:?}", back[0]);
    // full screen is read back where the backend has it, and is unsupported (nothing changed) where it does not
    if caps.window_fullscreen {
        let o = s.act(APP, &on(WindowOp::Fullscreen)).must("put a window in full screen")?;
        ensure!(o.verified, "full screen is read back: {o:?}");
        s.act(APP, &move_to(&w.id, 5, 5)).must_fail(ErrorCode::Conflict, "move a window in full screen")?;
        let o = s.act(APP, &on(WindowOp::ExitFullscreen)).must("take a window out of full screen")?;
        ensure!(o.verified, "leaving full screen is read back: {o:?}");
    } else {
        s.act(APP, &on(WindowOp::Fullscreen)).must_fail(ErrorCode::Unsupported, "full screen where there is none")?;
        let Ok(CapResult::Windows { windows: same }) = s.capability(&Capability::Windows { app: APP.into() }) else { return Err("list_windows after a refused full screen".into()) };
        ensure!(!same[0].fullscreen && !same[0].minimized, "a refused full screen changed nothing: {:?}", same[0]);
    }
    // the fixture app is in front, so a raise is allowed everywhere; it does not move, resize or minimize anything
    s.act(APP, &on(WindowOp::Raise)).must("raise a window of the app in front")?;
    ensure_eq!(s.plan(APP, &move_to(&w.id, 1, 1)).must("a dry run of a window move")?.verdict, deskhand_core::PlanVerdict::Would, "a window move can be planned");
    s.act(APP, &move_to("99", 0, 0)).must_fail(ErrorCode::NotFound, "move a window that does not exist")?;
    s.act(APP, &Action::Window { id: w.id.clone(), title: None, op: WindowOp::Resize { w: 1, h: 1 } }).must_fail(ErrorCode::InvalidInput, "resize to a size no window can have")?;
    s.capability(&Capability::Windows { app: "NoSuchApp".into() }).must_fail(ErrorCode::NotFound, "list the windows of an unknown app")?;
    let o = s.act(APP, &Action::Window { id: w.id.clone(), title: None, op: WindowOp::Close }).must("close a window")?;
    ensure!(o.verified, "a close is read back: {o:?}");
    let Ok(CapResult::Windows { windows: left }) = s.capability(&Capability::Windows { app: APP.into() }) else { return Err("list_windows after a close".into()) };
    ensure!(left.is_empty(), "the closed window is gone: {left:?}");
    Ok(())
}

/// A raise puts a window in front of other apps' windows on Windows and X11, so it follows the foreground rule: with its
/// app in the background it is refused with `foreground_required`, nothing is written, and a dry run says so. Every other
/// window operation needs no front. Where a raise stays inside the app (macOS, the fake) it works from the background.
pub fn window_raise_follows_the_foreground_rule(b: &dyn Backend) -> Check {
    let caps = b.caps();
    if !caps.window_management { return Ok(()); } // nothing to raise: `window_management` already checks it is unsupported
    let mut s = open(b);
    let Ok(CapResult::Windows { windows }) = s.capability(&Capability::Windows { app: APP.into() }) else { return Err("list_windows".into()) };
    let id = windows.first().ok_or("the fixture app lists no window")?.id.clone();
    let on = |op| Action::Window { id: id.clone(), title: None, op };
    s.put_in_background();
    if caps.window_raise_needs_front {
        let p = s.plan(APP, &on(WindowOp::Raise)).must("a dry run of a raise")?;
        ensure_eq!((p.verdict, p.code.as_deref()), (deskhand_core::PlanVerdict::Refused, Some("foreground_required")), "a raise of a background app is refused in the plan");
        s.act(APP, &on(WindowOp::Raise)).must_fail(ErrorCode::ForegroundRequired, "raise a window of an app in the background")?;
        // nothing else needs the front
        let o = s.act(APP, &on(WindowOp::Move { x: 30, y: 40 })).must("move a window of an app in the background")?;
        ensure!(o.verified, "a move is read back: {o:?}");
    } else {
        s.act(APP, &on(WindowOp::Raise)).must("raise a window of an app in the background")?;
    }
    Ok(())
}

/// R5.2: the fixture starts in the background; after the action has returned it comes to the front by itself. A backend
/// with a focus watch counts that as a late steal, says so in the next result, hands the front back (restore on) and, if
/// the person touched the input at that moment, leaves everything alone and counts nothing.
pub fn a_late_front_steal_is_seen_and_handled_by_the_focus_watch(b: &dyn Backend) -> Check {
    let caps = b.caps();
    type Staged = Option<(Box<dyn Subject>, deskhand_core::Outcome)>;
    let run = |by_person: bool| -> Result<Staged, String> {
        let mut s = b.subject(Opts { restore_focus: true, ..Opts::default() });
        let t = s.tree(APP).must("read")?;
        let save = id_of(&t, "AXButton", "Save")?;
        s.put_in_background();
        let was = s.front();
        if !s.app_takes_the_front_later(300, by_person) { return Ok(None); }
        ensure!(was.is_some(), "the fixture's own front is readable before the action");
        s.act(APP, &click(&save)).must("a press while the app is in the background")?;
        // the steal happens ~300 ms in, while the watch's window is open; give the watch and its hand-back time to finish
        std::thread::sleep(std::time::Duration::from_millis(900));
        // the next call collects what the watch saw
        let o = s.act(APP, &click(&save)).must("the next press")?;
        Ok(Some((s, o)))
    };
    let Some((mut s, o)) = run(false)? else {
        ensure!(!caps.focus_watch, "the backend claims a focus watch but the rig could not stage a late steal");
        return Ok(());
    };
    ensure!(caps.focus_watch, "this backend says it has no focus watch, yet it saw a late steal: {o:?}");
    let m = s.metrics().must("metrics")?;
    ensure_eq!(m.focus_steals, 1, "one late steal is counted once ({m:?})");
    ensure_eq!(m.late_focus_steals, 1, "it came after the action returned ({m:?})");
    ensure_eq!((m.focus_restored, m.focus_restore_failures), (1, 0), "the front was handed back and that worked ({m:?})");
    ensure!(o.summary.contains("came to the front") && o.summary.contains("handed back"), "the next result says what happened: {:?}", o.summary);
    ensure!(s.front().as_deref() != Some(APP), "the person's app is in front again, not the fixture: {:?}", s.front());
    // the person touched the keyboard at that moment: their change of front stands, and nothing is counted against the action
    let (mut s, o) = run(true)?.ok_or("a rig that staged the first steal stages this one")?;
    let m = s.metrics().must("metrics")?;
    ensure_eq!((m.focus_steals, m.focus_restored, m.focus_restore_failures), (0, 0, 0), "a change the person made is not a steal and is not undone ({m:?})");
    ensure!(!o.summary.contains("came to the front"), "and the result does not blame the action: {:?}", o.summary);
    let front = s.front();
    ensure_eq!(front.as_deref(), Some(APP), "the front stays where the person put it");
    Ok(())
}

/// R2.6: text from pixels. The recogniser is canned in every mock (what it finds is set with `show_on_screen`); what is under
/// test is everything the backend shares and does around it: the conversion to screen points, reading order, merging duplicates,
/// the confidence floor, the ids, the refusals and what a missing piece says.
pub fn ocr(b: &dyn Backend) -> Check {
    let caps = b.caps();
    let ask = Capability::Ocr { app: APP.into() };
    // whatever the backend, a denied app is never read
    let mut denied = b.subject(Opts { policy: Policy::deny(vec![APP.into()]), ..Opts::default() });
    denied.capability(&ask).must_fail(ErrorCode::PolicyBlocked, "ocr of a denied app")?;
    ensure_eq!(denied.metrics().must("metrics")?.pixel_reads, 0, "a refused read is not counted as a read");

    if caps.ocr == Ocr::Unsupported {
        let mut s = open(b);
        s.capability(&ask).must_fail(ErrorCode::Unsupported, "ocr where there is no recogniser")?;
        ensure!(s.detail().is_some_and(|d| d.contains("no way to read text from pixels")), "and it says so");
        let mut s = b.subject(Opts { ocr_engine_missing: true, ..Opts::default() });
        s.capability(&ask).must_fail(ErrorCode::Unsupported, "ocr where there is no recogniser, and none is missing")?;
        return Ok(());
    }

    // the recogniser is missing: unavailable, with what to install, before any picture is taken
    let mut s = b.subject(Opts { ocr_engine_missing: true, ..Opts::default() });
    s.capability(&ask).must_fail(ErrorCode::Unavailable, "ocr with the recogniser missing")?;
    let d = s.detail().unwrap_or_default();
    ensure!(d.contains("install") || d.contains("Add-WindowsCapability"), "a missing recogniser says what to install: {d:?}");
    ensure_eq!(s.metrics().must("metrics")?.pixel_reads, 0, "a read that failed is not counted");

    if caps.ocr == Ocr::NeedsWindowCapture {
        let mut s = open(b);
        s.capability(&ask).must_fail(ErrorCode::Unsupported, "ocr where no window picture can be taken yet")?;
        let d = s.detail().unwrap_or_default();
        ensure!(d.contains("picture of a window"), "and it says what is missing: {d:?}");
        // the tree read is untouched, and is not an error either
        let t = s.tree(APP).must("a read of the app")?;
        ensure!(t.find("AXPixelRegion", None).is_none(), "a tree with content is never read from pixels");
        return Ok(());
    }

    let mut s = open(b);
    ensure!(s.show_on_screen(&[
        ("Options", 0.9, 100, 150, 80, 20),
        ("Start", 0.9, 100, 100, 60, 20),
        ("Start", 0.8, 100, 100, 60, 20),   // the same text over the same place: one
        ("noise", 0.1, 300, 300, 50, 20),   // below the confidence floor
        ("Right", 0.9, 400, 100, 40, 20),   // the same row as Start, to its right
    ]), "the rig can feed the recogniser");
    let CapResult::Pixels { tree } = s.capability(&ask).must("ocr")? else { return Err("ocr answers with pixels".into()) };
    ensure_eq!(tree.role.as_str(), "AXPixelRegion", "the root of a read from pixels");
    ensure!(tree.note.as_deref().is_some_and(|n| n.contains("OCR")), "the region says where it came from: {:?}", tree.note);
    ensure!(tree.bounds.is_some_and(|r| r.w > 0 && r.h > 0), "the region is the window: {:?}", tree.bounds);
    let texts: Vec<_> = tree.children.iter().map(|c| (c.id.as_str(), c.title.as_str(), c.bounds.map(|r| (r.x, r.y, r.w, r.h)))).collect();
    ensure_eq!(texts, vec![
        ("o0", "Start", Some((100, 100, 60, 20))),
        ("o1", "Right", Some((400, 100, 40, 20))),
        ("o2", "Options", Some((100, 150, 80, 20))),
    ], "texts in reading order (rows from the top, each left to right) at the places they were drawn, in screen points, duplicate merged and noise dropped");
    ensure!(tree.children.iter().all(|c| c.role == "AXPixelText"), "every text is a pixel text");
    // an id of this read is not an accessibility element: nothing reaches the app
    s.act(APP, &click("o0")).must_fail(ErrorCode::Unsupported, "press on a text read from pixels")?;
    let m = s.metrics().must("metrics")?;
    ensure_eq!(m.pixel_reads, 1, "one read counted");
    // an app with a tree is read from the tree, not from pixels
    let t = s.tree(APP).must("a read of the app")?;
    ensure!(t.find("AXPixelRegion", None).is_none(), "a tree with content is never read from pixels");
    Ok(())
}

/// R7.6: a window lease names a window by the id `list_windows` gave and then judges an element by whether its id lies under
/// that one (`element_in_window`). That only holds if the listing's ids are the ids the same windows have in `read_tree`:
/// every listed window is found in a full read under its id with its title, and an element read inside a window is in that
/// window's scope, before and after a dialog opens. Where windows cannot be listed, `window_management` checks the refusal.
pub fn window_ids_match_the_tree(b: &dyn Backend) -> Check {
    if !b.caps().window_management { return Ok(()); }
    let mut s = open(b);
    for dialog in [false, true] {
        if dialog { s.open_dialog(); }
        let Ok(CapResult::Windows { windows }) = s.capability(&Capability::Windows { app: APP.into() }) else { return Err(format!("list_windows (dialog open: {dialog})")) };
        ensure!(!windows.is_empty(), "the fixture app lists no window (dialog open: {dialog})");
        let t = s.tree_view(APP, true).must("read the whole tree")?;
        for w in &windows {
            let n = t.find_by_id(&w.id).ok_or_else(|| format!("listed window {:?} has id {:?}, which is not in the tree (dialog open: {dialog}):\n{}", w.title, w.id, t.render()))?;
            ensure_eq!(n.title, w.title, "the tree's node at listed window id {:?} (dialog open: {dialog})", w.id);
        }
        let main = windows.iter().find(|w| w.title == "Main").ok_or_else(|| format!("no window titled Main in {windows:?}"))?;
        let save = id_of(&t, "AXButton", "Save")?;
        ensure!(deskhand_core::element_in_window(&save, &main.id), "Save ({save}) is read inside Main, so it is in Main's scope ({})", main.id);
        for other in windows.iter().filter(|w| w.id != main.id && !deskhand_core::element_in_window(&w.id, &main.id)) {
            ensure!(!deskhand_core::element_in_window(&save, &other.id), "Save ({save}) is not in window {:?} ({})", other.title, other.id);
        }
        if let (Some(ok), Some(confirm)) = (t.find("AXButton", Some("OK")), windows.iter().find(|w| w.title == "Confirm")) {
            ensure!(deskhand_core::element_in_window(&ok.id, &confirm.id), "OK ({}) is in the Confirm window's scope ({})", ok.id, confirm.id);
        }
    }
    Ok(())
}
