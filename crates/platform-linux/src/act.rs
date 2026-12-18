//! `Perform`, `TypeText`, `Key`, `Launch` and `Activate` on Linux, written against the `A11y` trait.
//!
//! Two kinds of delivery, and the rule that separates them (see `input.rs` for why):
//! - **AT-SPI** (`Perform`, `TypeText` through `EditableText`): reaches a window in the background on X11 and
//!   Wayland alike, moves no pointer and presses no key. Read back wherever the interface lets us.
//! - **XTEST key events** (`Key`, X11 only): go to the focused window. So they are sent only when the app *is*
//!   the front app, only once the person has been idle, and the check is made again after the wait.
//!
//! Passwords: typing into a password control, and plain characters while one has the focus, are refused.
use crate::input::{action_for, desktop_alias, desktop_id, splice_chars, x11_chord, Session};
use crate::model::{AtspiPlatform, El, A11y};
use crate::roles::{has_state, STATE_EDITABLE, STATE_FOCUSED, STATE_SHOWING};
use deskhand_core::{foreground_gate, parse_chord, password_safe_chord, same_number, snippet, step_value, yield_then_gate_then_send, yield_to_human_with, ErrorCode, Outcome, Platform, Step, Verb};
use std::cell::Cell;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(40);
/// The most elements looked at while searching for the one with the focus.
const FOCUS_SEARCH_NODES: usize = 2000;

/// What a search for the focused element found.
struct Focus {
    found: Vec<El>,
    /// The search covered every showing element.
    complete: bool,
}

fn num(n: f64) -> String { format!("{n}") }

impl<B: A11y + 'static> AtspiPlatform<B> {
    /// Hold until the person has stopped using the keyboard and mouse (at most five seconds). The time
    /// waited is counted from the sleeps, so a mock transport with no real sleep still ends.
    fn wait_for_human(&self) -> Result<(), ErrorCode> {
        let waited = Cell::new(Duration::ZERO);
        yield_to_human_with(|| self.a11y.idle_secs(), || waited.get(), |d| { self.a11y.sleep(d); waited.set(waited.get() + d); })
    }

    /// The elements under `root` that are showing and have the keyboard focus, in tree order, and whether the
    /// search covered everything. AT-SPI has no cheap "which element has the focus" for an app, so this walks
    /// the tree; a walk that ran out of budget or hit an element it could not read has not shown that nothing
    /// else is focused, and callers must treat it as unknown, never as "no password".
    fn focused_elements(&self, root: &El) -> Focus {
        let mut found = vec![];
        let mut complete = true;
        let mut stack = vec![root.clone()];
        let mut budget = FOCUS_SEARCH_NODES;
        while let Some(el) = stack.pop() {
            if budget == 0 { complete = false; break; }
            budget -= 1;
            let states = self.a11y.states(&el);
            // what is not showing is not where the keyboard is (and its subtree need not be read)
            if !states.is_empty() && !has_state(&states, STATE_SHOWING) && el != *root { continue; }
            if has_state(&states, STATE_FOCUSED) { found.push(el.clone()); }
            match self.a11y.children(&el) {
                Ok(mut kids) => { kids.reverse(); stack.extend(kids); } // reversed, so the first child is popped first
                Err(_) => complete = false,
            }
        }
        Focus { found, complete }
    }

    fn is_password(&self, el: &El) -> bool { self.a11y.role_name(el).as_deref() == Some("password text") }

    /// The focused control, if it is one that can be typed into, and never when a password has the focus or the
    /// focus could not be searched in full.
    fn typing_target(&self, app: &str) -> Result<El, ErrorCode> {
        let focus = self.focused_elements(&self.app_root(app)?);
        if focus.found.iter().any(|e| self.is_password(e)) || !focus.complete { return Err(ErrorCode::Unsupported); } // passwords are for the person
        if focus.found.is_empty() { return Err(ErrorCode::NotFound); }
        focus.found.into_iter()
            .find(|e| {
                let ifaces = self.a11y.interfaces(e);
                ifaces.iter().any(|i| i == "EditableText") && ifaces.iter().any(|i| i == "Text") && has_state(&self.a11y.states(e), STATE_EDITABLE)
            })
            .ok_or(ErrorCode::Unsupported)
    }

    /// With a password in the focus only moving and submitting keys may go out (no typing, pasting, cutting,
    /// undoing or deleting: see `password_safe_chord`). It fails closed: when nothing was found focused, or the
    /// search did not cover everything, a password may have the focus unseen, so only those keys go out then too
    /// (a character with nothing focused is `not_found`).
    fn refuse_password_focus(&self, app: &str, chord: &deskhand_core::Chord) -> Result<(), ErrorCode> {
        let focus = self.focused_elements(&self.app_root(app)?);
        if focus.found.iter().any(|e| self.is_password(e)) && !password_safe_chord(chord) { return Err(ErrorCode::Unsupported); }
        if (focus.found.is_empty() || !focus.complete) && !password_safe_chord(chord) {
            return Err(if focus.found.is_empty() && focus.complete && chord.types_text() { ErrorCode::NotFound } else { ErrorCode::Unsupported });
        }
        Ok(())
    }

    pub(crate) fn activate(&self, app: &str) -> Result<Outcome, ErrorCode> {
        // asking for the front is an X11 convention (`_NET_ACTIVE_WINDOW`); a Wayland compositor decides alone
        if self.a11y.session() != Session::X11 { return Err(ErrorCode::Unsupported); }
        let root = self.app_root(app)?;
        let pid = self.a11y.app_pid(&root).ok_or(ErrorCode::Unsupported)?;
        self.wait_for_human()?; // taking the front while the person is typing would send their keystrokes elsewhere
        self.a11y.activate_pid(pid)?;
        for _ in 0..5 {
            if self.frontmost().as_deref() == Some(app) {
                return Ok(Outcome::new(format!("{app} is in front; verified"), true).with_delivery("os"));
            }
            self.a11y.sleep(Duration::from_millis(100));
        }
        Err(ErrorCode::VerifyFailed) // the window manager did not give it the front
    }

    /// Start a desktop entry by id (`gtk-launch`), unless an app of that name is already running. Only an entry
    /// that could be read is started (an id with no entry is `not_found`, so nothing the policy has not seen
    /// ever runs). The applications that newly appear on the accessibility bus are remembered as what this
    /// launch started, so the policy can judge them by their real names; if none appears, the launch is
    /// recorded as unidentified, and under a policy the name is then refused.
    pub(crate) fn launch(&self, app: &str, activate: bool) -> Result<Outcome, ErrorCode> {
        let id = desktop_id(app).ok_or(ErrorCode::InvalidInput)?;
        let name = desktop_alias(&id).unwrap_or_else(|| id.clone());
        let running = |p: &Self| p.app_root(&name).is_ok();
        let was_running = running(self);
        let mut fresh: Vec<El> = vec![];
        if !was_running {
            self.entry(app).ok_or(ErrorCode::NotFound)?;
            let before = self.a11y.applications().unwrap_or_default();
            self.a11y.launch_entry(&id)?;
            let new_apps = |p: &Self| p.a11y.applications().unwrap_or_default().into_iter().filter(|a| !before.contains(a)).collect::<Vec<El>>();
            for _ in 0..100 {
                fresh = new_apps(self);
                if running(self) || !fresh.is_empty() {
                    self.a11y.sleep(Duration::from_millis(200)); // a second window or helper may follow at once
                    fresh = new_apps(self);
                    break;
                }
                self.a11y.sleep(Duration::from_millis(100));
            }
            let mut l = self.launches.lock().unwrap_or_else(|p| p.into_inner());
            if fresh.is_empty() && !running(self) { l.unidentified.insert(name.clone()); } else { l.unidentified.remove(&name); }
            l.apps.insert(name.clone(), fresh.clone());
        }
        let up = running(self);
        let how = if was_running { "was already running" } else { "started" };
        if !up {
            if fresh.is_empty() {
                // the app's accessibility name need not be its entry's name: say so rather than claim it is there
                return Ok(Outcome::new(format!("{app} {how}, but no application appeared on the accessibility bus within 10 s that could be tied to it; under a policy it is refused until one named `{name}` appears; read list_apps"), false).with_delivery("os"));
            }
            let names: Vec<String> = fresh.iter().filter_map(|e| self.a11y.name(e)).map(|n| format!("`{n}`")).collect();
            return Ok(Outcome::new(format!("{app} {how}; the application that appeared is called {}: use that as the app name afterwards", names.join(", ")), false).with_delivery("os"));
        }
        if !activate {
            return Ok(Outcome::new(format!("{app} {how}; use `{name}` as the app name afterwards"), true).with_delivery("os"));
        }
        if self.a11y.session() != Session::X11 {
            return Ok(Outcome::new(format!("{app} {how}; NOT brought forward: this session does not let an app take the front (Wayland); use `{name}` as the app name afterwards"), false).with_delivery("os"));
        }
        // never pull the front from under someone who is typing; the app is started either way
        if self.wait_for_human().is_err() {
            return Ok(Outcome::new(format!("{app} {how}; NOT brought forward because you are using the keyboard or mouse; use `{name}` as the app name afterwards"), false).with_delivery("os"));
        }
        Ok(match self.activate(&name) {
            Ok(_) => Outcome::new(format!("{app} {how} as `{name}`; in front; verified"), true),
            Err(_) => Outcome::new(format!("{app} {how} as `{name}`; could not be brought to the front"), false),
        }.with_delivery("os"))
    }

    pub(crate) fn perform(&self, app: &str, id: &str, verb: &Verb) -> Result<Outcome, ErrorCode> {
        let el = self.resolve(app, id)?;
        let has = |i: &str| self.a11y.interfaces(&el).iter().any(|x| x == i);
        match verb {
            Verb::ScrollToVisible => {
                let before = self.a11y.bounds(&el);
                if !self.a11y.scroll_to(&el)? { return Err(ErrorCode::Unsupported); }
                self.a11y.sleep(Duration::from_millis(60)); // scrolling animates
                let moved = self.a11y.bounds(&el) != before;
                Ok(if moved {
                    Outcome::new(format!("scrolled {id} into view; its position changed; verified"), true)
                } else {
                    Outcome::new(format!("asked {id} to scroll into view; its position did not change (already visible, or not scrollable)"), false)
                }.with_delivery("ax"))
            }
            Verb::Focus => {
                if !self.a11y.grab_focus(&el)? { return Err(ErrorCode::Unsupported); }
                for _ in 0..4 {
                    if has_state(&self.a11y.states(&el), STATE_FOCUSED) {
                        return Ok(Outcome::new(format!("focused {id}; verified"), true).with_delivery("ax"));
                    }
                    self.a11y.sleep(POLL);
                }
                Err(ErrorCode::VerifyFailed) // the toolkit said yes and the element does not have the focus
            }
            Verb::ShowMenu => {
                let names = self.a11y.action_names(&el);
                let i = action_for(verb, &names).ok_or(ErrorCode::Unsupported)?;
                if !self.a11y.do_action(&el, i as i32)? { return Err(ErrorCode::Unsupported); }
                // AT-SPI has no state that says "its menu is open"
                Ok(Outcome::new(format!("asked {id} to show its menu (`{}`); read the app to see it", names[i]), false).with_delivery("ax"))
            }
            Verb::Increment | Verb::Decrement => {
                let up = *verb == Verb::Increment;
                let word = if up { "incremented" } else { "decremented" };
                // the Value interface says where the value is and how far one step is, and can be read back
                if let Some(r) = self.a11y.value_range(&el).filter(|r| r.step > 0.0) {
                    let target = match step_value(r.value, r.min, r.max, r.step, up) {
                        Step::To(v) => v,
                        Step::AtLimit => return Ok(Outcome::new(format!("{id} is at its {} ({}); nothing to {}", if up { "maximum" } else { "minimum" }, num(r.value), if up { "increment" } else { "decrement" }), false).with_delivery("ax")),
                        Step::Unsteppable => return Err(ErrorCode::Unsupported),
                    };
                    if !self.a11y.set_current_value(&el, target)? { return Err(ErrorCode::Unsupported); }
                    for _ in 0..4 {
                        match self.a11y.value_range(&el) {
                            Some(now) if same_number(now.value, target) => {
                                return Ok(Outcome::new(format!("{word} {id}; value {} -> {}; verified", num(r.value), num(now.value)), true)
                                    .with_diff(num(r.value), num(now.value)).with_delivery("ax"));
                            }
                            Some(now) if !same_number(now.value, r.value) => return Err(ErrorCode::VerifyFailed), // it changed, but not as asked
                            _ => self.a11y.sleep(POLL),
                        }
                    }
                    return Err(ErrorCode::VerifyFailed); // the write was accepted and nothing happened
                }
                // otherwise an action the toolkit names for it, which cannot be read back
                let names = self.a11y.action_names(&el);
                let i = action_for(verb, &names).ok_or(ErrorCode::Unsupported)?;
                if !self.a11y.do_action(&el, i as i32)? { return Err(ErrorCode::Unsupported); }
                Ok(Outcome::new(format!("{word} {id} (`{}`); the control reports no value, so not read back", names[i]), false).with_delivery("ax"))
            }
            Verb::Select { start, len } => {
                if self.is_password(&el) || !has("Text") { return Err(ErrorCode::Unsupported); }
                let total = self.a11y.char_count(&el).ok_or(ErrorCode::Unsupported)?;
                let (s, e) = (i32::try_from(*start).map_err(|_| ErrorCode::InvalidInput)?, i32::try_from(start.saturating_add(*len)).map_err(|_| ErrorCode::InvalidInput)?);
                if e > total { return Err(ErrorCode::InvalidInput); }
                if *len == 0 {
                    if !self.a11y.set_caret(&el, s)? { return Err(ErrorCode::Unsupported); }
                    return match self.a11y.caret(&el) {
                        Some(c) if c == s => Ok(Outcome::new(format!("put the caret at character {start} of {id}; verified"), true).with_delivery("ax")),
                        Some(_) => Err(ErrorCode::VerifyFailed),
                        None => Ok(Outcome::new(format!("put the caret at character {start} of {id}; not read back"), false).with_delivery("ax")),
                    };
                }
                if !self.a11y.select_range(&el, s, e)? { return Err(ErrorCode::Unsupported); }
                let picked = self.a11y.text_range(&el, s, e);
                match (self.a11y.selection(&el), picked) {
                    (Some((a, b)), Some(p)) if (a, b) == (s, e) => Ok(Outcome::new(format!("selected characters {start}..{e} of {id}; verified"), true).with_diff("", snippet(&p, 200)).with_delivery("ax")),
                    (Some(_), _) => Err(ErrorCode::VerifyFailed),
                    (None, _) => Err(ErrorCode::VerifyFailed), // asked for a selection and the control has none
                }
            }
        }
    }

    /// Insert text at the caret of the focused control through `EditableText`, read back exactly. It does not
    /// replace a selection (AT-SPI has no safe replace: delete-then-insert can leave half a change behind), so
    /// a non-empty selection is refused; and it needs no key events, so the app can be in the background.
    pub(crate) fn type_text(&self, app: &str, text: &str) -> Result<Outcome, ErrorCode> {
        if text.is_empty() || text.contains('\0') { return Err(ErrorCode::InvalidInput); }
        self.app_root(app)?;
        self.typing_target(app)?;
        self.wait_for_human()?;
        let el = self.typing_target(app)?; // what had the focus before the wait may not any more
        let before = self.a11y.text(&el).ok_or(ErrorCode::Unsupported)?;
        if self.a11y.selection(&el).is_some_and(|(s, e)| s != e) { return Err(ErrorCode::Unsupported); }
        let caret = match self.a11y.caret(&el) {
            Some(c) if c >= 0 => c,
            _ if before.is_empty() => 0, // an empty control has its caret at the start whatever it says
            _ => return Err(ErrorCode::Unsupported), // a caret that cannot be read is not guessed
        };
        let want = splice_chars(&before, caret as usize, text).ok_or(ErrorCode::Unsupported)?;
        if !self.a11y.insert_text(&el, caret, text)? { return Err(ErrorCode::Unsupported); }
        let after = self.a11y.text(&el).unwrap_or_default();
        if after != want { return Err(ErrorCode::VerifyFailed); }
        // the caret goes after what was typed, so the next text follows it instead of landing in front of it
        let n = text.chars().count() as i32;
        if self.a11y.caret(&el) != Some(caret + n) { let _ = self.a11y.set_caret(&el, caret + n); }
        Ok(Outcome::new(format!("typed {} characters at the caret; verified", text.chars().count()), true)
            .with_diff(snippet(&before, 200), snippet(&after, 200)).with_delivery("ax"))
    }

    /// Press one key or chord in the app, which must be the front app, on an X11 session. Wayland has no
    /// safe synthetic input, so there it is `unsupported` whatever the chord. The effect of a key cannot be
    /// read back in general, so the result says so; if the focused control's text changed it says that.
    pub(crate) fn press_key(&self, app: &str, spec: &str) -> Result<Outcome, ErrorCode> {
        if self.a11y.session() != Session::X11 { return Err(ErrorCode::Unsupported); }
        let chord = parse_chord(spec).ok_or(ErrorCode::InvalidInput)?;
        let keys = x11_chord(&chord)?; // the Super key and window switchers are refused here
        let root = self.app_root(app)?;
        // refuse a background app at once, without making the person wait first; checked again after the wait
        foreground_gate(app, self.frontmost().as_deref())?;
        self.refuse_password_focus(app, &chord)?;
        let target = self.focused_elements(&root).found.into_iter().find(|e| self.a11y.interfaces(e).iter().any(|i| i == "Text"));
        let before = yield_then_gate_then_send(
            || self.wait_for_human(),
            || {
                foreground_gate(app, self.frontmost().as_deref())?;
                self.refuse_password_focus(app, &chord)?;
                Ok(target.as_ref().and_then(|e| self.a11y.text(e)))
            },
            |before| { self.a11y.send_chord(&keys)?; Ok(before) },
        )?;
        self.a11y.sleep(Duration::from_millis(40));
        let after = target.as_ref().and_then(|e| self.a11y.text(e));
        let changed = matches!((&before, &after), (Some(b), Some(a)) if a != b);
        let mut o = Outcome::new(
            if changed { format!("pressed {spec}; the focused control's text changed; effect otherwise not read back") } else { format!("pressed {spec}; effect not read back") },
            false,
        ).with_delivery("event");
        if let (true, Some(b), Some(a)) = (changed, before, after) { o = o.with_diff(snippet(&b, 200), snippet(&a, 200)); }
        Ok(o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::mock::{bits, clear_bit, set_bit, Item, Mock};
    use crate::model::ValueRange;
    use crate::roles::{STATE_ACTIVE, STATE_EDITABLE, STATE_MULTI_LINE};
    use deskhand_core::{Action, Bounds, ElementId, Foreground};
    use std::time::Duration;

    const APP: &str = "Gedit";
    // item indexes; ids are "<n-2>" below the frame at "0": the frame is child 0 of the app, so item i is "0.<i-2>"
    const FRAME: usize = 1;
    const SAVE: usize = 2;
    const BODY: usize = 3;
    const NAME: usize = 4;
    const PASSWORD: usize = 5;
    const VOLUME: usize = 6;
    const FAR_ROW: usize = 7;
    const MENU_BUTTON: usize = 8;
    const SPIN: usize = 9;
    const STATIC: usize = 11;
    const NO_STEP: usize = 10;
    const OTHER_APP: usize = 12;
    const OTHER_FRAME: usize = 13;

    fn id(i: usize) -> String { format!("0.{}", i - 2) }
    fn item(name: &str, role: &str) -> Item { Item { name: name.into(), role: role.into(), states: bits(&[STATE_SHOWING]), ..Default::default() } }
    fn entry(name: &str, role: &str, text: &str) -> Item {
        Item { states: bits(&[STATE_SHOWING, STATE_EDITABLE]), ifaces: vec!["Text".into(), "EditableText".into()], text: Some(text.into()), focusable: true, caret: text.chars().count() as i32, ..item(name, role) }
    }
    fn slider(value: f64, step: f64) -> Option<ValueRange> { Some(ValueRange { value, min: 0.0, max: 10.0, step }) }

    fn mock() -> Mock {
        let items = vec![
            Item { pid: Some(100), children: vec![FRAME], ..item(APP, "application") },                                                              // 0
            Item { states: bits(&[STATE_SHOWING, STATE_ACTIVE]), children: (2..=11).collect(), extents: Some(Bounds::new(0, 0, 800, 600)), ..item("Doc", "frame") }, // 1
            Item { ifaces: vec!["Action".into()], actions: vec!["click".into()], focusable: true, ..item("Save", "push button") },                  // 2
            Item { states: bits(&[STATE_SHOWING, STATE_EDITABLE, STATE_MULTI_LINE, STATE_FOCUSED]), ..entry("Body", "text", "héllo") },            // 3
            entry("Name", "entry", ""),                                                                                                              // 4
            entry("Password", "password text", "not-a-secret"),                                                                                            // 5
            Item { ifaces: vec!["Value".into()], value: slider(5.0, 1.0), focusable: true, ..item("Volume", "slider") },                           // 6
            Item { scrolls: true, extents: Some(Bounds::new(10, 900, 100, 20)), ..item("Far row", "label") },                                       // 7
            Item { ifaces: vec!["Action".into()], actions: vec!["click".into(), "popup".into()], ..item("Menu", "push button") },                   // 8
            Item { ifaces: vec!["Action".into()], actions: vec!["increment".into(), "decrement".into()], ..item("Spin", "spin button") },          // 9
            Item { ifaces: vec!["Value".into()], value: slider(5.0, 0.0), ..item("NoStep", "slider") },                                              // 10
            item("Status", "label"),                                                                                                                 // 11
            Item { pid: Some(200), children: vec![OTHER_FRAME], ..item("Other", "application") },                                                    // 12
            item("OtherWin", "frame"),                                                                                                               // 13
        ];
        let mut m = Mock::new(items, vec![0, OTHER_APP]);
        m.entries = vec![("calc".into(), 14)];
        m.infos = vec![("calc".into(), crate::input::EntryInfo { name: Some("Calculator".into()), doubtful: false })];
        m.items.lock().unwrap().push(Item { pid: Some(300), children: vec![15], ..item("calc", "application") });
        m.items.lock().unwrap().push(item("CalcWin", "frame"));
        m
    }

    fn platform() -> AtspiPlatform<Mock> { AtspiPlatform::new(mock()) }
    fn focus(p: &AtspiPlatform<Mock>, i: usize) {
        let mut items = p.a11y.items.lock().unwrap();
        for it in items.iter_mut() { it.states = clear_bit(&it.states, STATE_FOCUSED); }
        items[i].states = set_bit(&items[i].states, STATE_FOCUSED);
    }
    fn front(p: &AtspiPlatform<Mock>, window: usize) {
        let mut items = p.a11y.items.lock().unwrap();
        for w in [FRAME, OTHER_FRAME, 15] { items[w].states = clear_bit(&items[w].states, STATE_ACTIVE); }
        items[window].states = set_bit(&items[window].states, STATE_ACTIVE);
    }
    fn text(p: &AtspiPlatform<Mock>, i: usize) -> Option<String> { p.a11y.items.lock().unwrap()[i].text.clone() }
    fn perform(p: &AtspiPlatform<Mock>, i: usize, v: Verb) -> Result<Outcome, ErrorCode> { p.act(APP, &Action::Perform(ElementId(id(i)), v)) }
    fn typed(p: &AtspiPlatform<Mock>, t: &str) -> Result<Outcome, ErrorCode> { p.act(APP, &Action::TypeText(t.into())) }
    fn key(p: &AtspiPlatform<Mock>, k: &str) -> Result<Outcome, ErrorCode> { p.act(APP, &Action::Key(k.into())) }
    fn chords(p: &AtspiPlatform<Mock>) -> Vec<String> { p.a11y.chords.lock().unwrap().clone() }

    // ---- perform ----

    #[test]
    fn scrolling_into_view_is_verified_by_the_element_moving() {
        let p = platform();
        let o = perform(&p, FAR_ROW, Verb::ScrollToVisible).unwrap();
        assert!(o.verified, "{o:?}");
        assert!(!perform(&p, FAR_ROW, Verb::ScrollToVisible).unwrap().verified, "already in view: nothing moved, nothing claimed");
        assert_eq!(perform(&p, STATIC, Verb::ScrollToVisible).unwrap_err(), ErrorCode::Unsupported, "the toolkit said no");
    }

    #[test]
    fn focus_is_verified_by_the_focused_state() {
        let p = platform();
        let o = perform(&p, NAME, Verb::Focus).unwrap();
        assert!(o.verified, "{o:?}");
        assert!(has_state(&p.a11y.states(&("bus".to_string(), format!("/{NAME}"))), STATE_FOCUSED));
        assert_eq!(perform(&p, STATIC, Verb::Focus).unwrap_err(), ErrorCode::Unsupported);
        let mut m = mock();
        m.swallow_focus = true;
        assert_eq!(perform(&AtspiPlatform::new(m), NAME, Verb::Focus).unwrap_err(), ErrorCode::VerifyFailed, "a focus that did not take is not a success");
    }

    #[test]
    fn show_menu_runs_the_toolkits_menu_action_and_does_not_claim_to_have_read_it_back() {
        let p = platform();
        let o = perform(&p, MENU_BUTTON, Verb::ShowMenu).unwrap();
        assert!(!o.verified && o.summary.contains("popup"), "{o:?}");
        assert_eq!(p.a11y.actions.lock().unwrap().get(&MENU_BUTTON), Some(&1), "the action was done once");
        assert_eq!(perform(&p, SAVE, Verb::ShowMenu).unwrap_err(), ErrorCode::Unsupported, "only `click`: no menu action");
        assert_eq!(p.a11y.actions.lock().unwrap().get(&SAVE), None, "and nothing was pressed instead");
    }

    #[test]
    fn increment_steps_the_value_interface_by_its_minimum_increment_and_reads_back() {
        let p = platform();
        let o = perform(&p, VOLUME, Verb::Increment).unwrap();
        assert!(o.verified && o.summary.contains("5 -> 6"), "{o:?}");
        perform(&p, VOLUME, Verb::Decrement).unwrap();
        perform(&p, VOLUME, Verb::Decrement).unwrap();
        assert_eq!(p.a11y.items.lock().unwrap()[VOLUME].value.unwrap().value, 4.0);
        p.a11y.items.lock().unwrap()[VOLUME].value = slider(10.0, 1.0);
        let o = perform(&p, VOLUME, Verb::Increment).unwrap();
        assert!(!o.verified && o.summary.contains("maximum"), "{o:?}");
        let mut m = mock();
        m.swallow_value = true;
        assert_eq!(perform(&AtspiPlatform::new(m), VOLUME, Verb::Increment).unwrap_err(), ErrorCode::VerifyFailed);
    }

    #[test]
    fn increment_falls_back_to_a_named_action_and_says_it_could_not_read_it_back() {
        let p = platform();
        let o = perform(&p, SPIN, Verb::Increment).unwrap();
        assert!(!o.verified && o.summary.contains("increment"), "{o:?}");
        assert_eq!(p.a11y.actions.lock().unwrap().get(&SPIN), Some(&1));
        let o = perform(&p, SPIN, Verb::Decrement).unwrap();
        assert!(o.summary.contains("decrement"));
        // a Value interface with no step does not guess one
        assert_eq!(perform(&p, NO_STEP, Verb::Increment).unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(p.a11y.items.lock().unwrap()[NO_STEP].value.unwrap().value, 5.0);
        assert_eq!(perform(&p, STATIC, Verb::Increment).unwrap_err(), ErrorCode::Unsupported);
    }

    #[test]
    fn select_counts_characters_and_reads_the_selection_back() {
        let p = platform();
        p.a11y.items.lock().unwrap()[BODY].text = Some("a\u{1F600}bc".into());
        let o = perform(&p, BODY, Verb::Select { start: 1, len: 2 }).unwrap();
        assert!(o.verified && o.after.as_deref() == Some("\u{1F600}b"), "{o:?}");
        assert_eq!(p.a11y.items.lock().unwrap()[BODY].selection, Some((1, 3)), "characters, not UTF-16 units");
        let o = perform(&p, BODY, Verb::Select { start: 2, len: 0 }).unwrap();
        assert!(o.verified && o.summary.contains("caret"), "{o:?}");
        assert_eq!(p.a11y.items.lock().unwrap()[BODY].caret, 2);
    }

    #[test]
    fn select_refuses_what_it_should_and_fails_what_did_not_stick() {
        let p = platform();
        assert_eq!(perform(&p, BODY, Verb::Select { start: 3, len: 5 }).unwrap_err(), ErrorCode::InvalidInput);
        assert_eq!(perform(&p, PASSWORD, Verb::Select { start: 0, len: 2 }).unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(perform(&p, STATIC, Verb::Select { start: 0, len: 0 }).unwrap_err(), ErrorCode::Unsupported, "no Text interface");
        let mut m = mock();
        m.swallow_select = true;
        assert_eq!(perform(&AtspiPlatform::new(m), BODY, Verb::Select { start: 0, len: 3 }).unwrap_err(), ErrorCode::VerifyFailed);
    }

    #[test]
    fn perform_resolves_ids_like_every_other_action() {
        let p = platform();
        let go = |i: &str| p.act(APP, &Action::Perform(ElementId(i.into()), Verb::Focus));
        assert_eq!(go("9.9").unwrap_err(), ErrorCode::NotFound);
        assert_eq!(go("a.b").unwrap_err(), ErrorCode::InvalidInput);
        assert_eq!(p.act("Nope", &Action::Perform(ElementId("0".into()), Verb::Focus)).unwrap_err(), ErrorCode::NotFound);
    }

    // ---- type_text ----

    #[test]
    fn typing_inserts_at_the_caret_in_characters_and_reads_it_back() {
        let p = platform();
        p.a11y.items.lock().unwrap()[BODY].caret = 1;
        let o = typed(&p, "XY").unwrap();
        assert!(o.verified && o.delivery.as_deref() == Some("ax"), "{o:?}");
        assert_eq!(text(&p, BODY).as_deref(), Some("hXYéllo"));
        assert_eq!((o.before.as_deref(), o.after.as_deref()), (Some("héllo"), Some("hXYéllo")));
        assert_eq!(p.a11y.items.lock().unwrap()[BODY].caret, 3, "the caret follows what was typed, so the next text comes after it");
        typed(&p, "!").unwrap();
        assert_eq!(text(&p, BODY).as_deref(), Some("hXY!éllo"));
        assert!(p.a11y.chords.lock().unwrap().is_empty(), "no key was sent");
    }

    #[test]
    fn typing_needs_no_front_app_and_works_in_any_session() {
        for session in [Session::Wayland, Session::Unknown] {
            let mut m = mock();
            m.session = session;
            let p = AtspiPlatform::new(m);
            front(&p, OTHER_FRAME);
            assert!(typed(&p, "x").unwrap().verified, "{session:?}");
        }
    }

    #[test]
    fn an_empty_control_has_its_caret_at_the_start_even_if_it_cannot_say() {
        let mut m = mock();
        m.blind_caret = true;
        let p = AtspiPlatform::new(m);
        focus(&p, NAME);
        assert!(typed(&p, "Ada").unwrap().verified);
        assert_eq!(text(&p, NAME).as_deref(), Some("Ada"));
        // but with text in it, a caret that cannot be read is not guessed
        focus(&p, BODY);
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(text(&p, BODY).as_deref(), Some("héllo"));
    }

    #[test]
    fn a_selection_is_not_replaced_because_there_is_no_safe_replace() {
        let p = platform();
        p.a11y.items.lock().unwrap()[BODY].selection = Some((1, 3));
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(text(&p, BODY).as_deref(), Some("héllo"));
        p.a11y.items.lock().unwrap()[BODY].selection = Some((2, 2)); // an empty selection is just a caret
        assert!(typed(&p, "x").is_ok());
    }

    #[test]
    fn a_password_is_never_typed_into_and_neither_is_anything_that_is_not_text() {
        let p = platform();
        focus(&p, PASSWORD);
        assert_eq!(typed(&p, "not-a-secret-typed").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(text(&p, PASSWORD).as_deref(), Some("not-a-secret"));
        focus(&p, SAVE);
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::Unsupported, "a button has no text to type into");
        // a password anywhere in the focus is the end of it, even next to an editable control
        {
            let mut items = p.a11y.items.lock().unwrap();
            items[NAME].states = set_bit(&items[NAME].states, STATE_FOCUSED);
            items[PASSWORD].states = set_bit(&items[PASSWORD].states, STATE_FOCUSED);
        }
        assert_eq!(typed(&p, "not-a-secret-typed").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(text(&p, NAME).as_deref(), Some(""));
    }

    #[test]
    fn typing_needs_text_a_focus_and_an_app() {
        let p = platform();
        assert_eq!(typed(&p, "").unwrap_err(), ErrorCode::InvalidInput);
        assert_eq!(typed(&p, "a\0b").unwrap_err(), ErrorCode::InvalidInput);
        assert_eq!(p.act("Nope", &Action::TypeText("x".into())).unwrap_err(), ErrorCode::NotFound);
        {
            let mut items = p.a11y.items.lock().unwrap();
            for it in items.iter_mut() { it.states = clear_bit(&it.states, STATE_FOCUSED); }
        }
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::NotFound, "nothing has the focus");
    }

    #[test]
    fn an_insert_the_app_ignored_is_a_verify_failure() {
        let mut m = mock();
        m.swallow_inserts = true;
        let p = AtspiPlatform::new(m);
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::VerifyFailed);
    }

    #[test]
    fn typing_waits_for_a_busy_person_before_touching_anything_and_gives_up_after_five_seconds() {
        let p = platform();
        *p.a11y.idle.lock().unwrap() = Some(0.0);
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::UserActive);
        assert_eq!(text(&p, BODY).as_deref(), Some("héllo"));
        assert!(*p.a11y.slept.lock().unwrap() >= Duration::from_millis(5000));
        *p.a11y.idle.lock().unwrap() = Some(0.2);
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::UserActive);
        *p.a11y.idle.lock().unwrap() = Some(0.4);
        assert!(typed(&p, "x").is_ok());
        // a session that cannot say how long the person has been idle is not held up
        *p.a11y.idle.lock().unwrap() = None;
        assert!(typed(&p, "y").is_ok());
    }

    #[test]
    fn focus_that_moves_into_a_password_while_waiting_stops_the_typing() {
        let p = platform();
        *p.a11y.idle_script.lock().unwrap() = [Some(0.0)].into_iter().collect();
        *p.a11y.on_idle.lock().unwrap() = Some(Box::new(|m| {
            let mut items = m.items.lock().unwrap();
            for it in items.iter_mut() { it.states = clear_bit(&it.states, STATE_FOCUSED); }
            items[PASSWORD].states = set_bit(&items[PASSWORD].states, STATE_FOCUSED);
        }));
        assert_eq!(typed(&p, "not-a-secret-typed").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(text(&p, PASSWORD).as_deref(), Some("not-a-secret"));
        assert_eq!(text(&p, BODY).as_deref(), Some("héllo"));
    }

    // ---- key ----

    #[test]
    fn a_key_is_sent_as_an_xdotool_spec_to_the_app_in_front() {
        let p = platform();
        let o = key(&p, "ctrl+shift+Left").unwrap();
        assert!(!o.verified && o.delivery.as_deref() == Some("event"), "a key is never claimed verified: {o:?}");
        key(&p, "Return").unwrap();
        assert_eq!(chords(&p), ["ctrl+shift+Left", "Return"]);
    }

    #[test]
    fn wayland_has_no_safe_synthetic_input_so_keys_are_unsupported_whatever_the_chord() {
        for session in [Session::Wayland, Session::Unknown] {
            let mut m = mock();
            m.session = session;
            let p = AtspiPlatform::new(m);
            for k in ["Return", "ctrl+a", "cmd+a", "not+a+key"] {
                assert_eq!(key(&p, k).unwrap_err(), ErrorCode::Unsupported, "{k} on {session:?}");
            }
            assert!(chords(&p).is_empty());
        }
        let mut m = mock();
        m.no_xdotool = true;
        assert_eq!(key(&AtspiPlatform::new(m), "Return").unwrap_err(), ErrorCode::Unsupported, "X11 without xdotool");
    }

    #[test]
    fn a_key_for_an_app_that_is_not_in_front_is_refused_and_nothing_is_sent() {
        let p = platform();
        front(&p, OTHER_FRAME);
        for k in ["Return", "ctrl+a", "Left", "a", "F5"] {
            assert_eq!(key(&p, k).unwrap_err(), ErrorCode::ForegroundRequired, "{k}");
        }
        // and when nothing is active at all, or the front cannot be told
        {
            let mut items = p.a11y.items.lock().unwrap();
            items[OTHER_FRAME].states = clear_bit(&items[OTHER_FRAME].states, STATE_ACTIVE);
        }
        assert_eq!(key(&p, "Return").unwrap_err(), ErrorCode::ForegroundRequired);
        assert!(chords(&p).is_empty());
        assert_eq!(*p.a11y.slept.lock().unwrap(), Duration::ZERO, "refused at once, without making the person wait");
    }

    #[test]
    fn a_background_app_is_refused_even_when_the_person_is_busy_and_without_waiting_for_them() {
        let p = platform();
        front(&p, OTHER_FRAME);
        *p.a11y.idle.lock().unwrap() = Some(0.0);
        assert_eq!(key(&p, "Return").unwrap_err(), ErrorCode::ForegroundRequired, "not user_active: the refusal does not depend on the person");
        assert_eq!(*p.a11y.slept.lock().unwrap(), Duration::ZERO);
    }

    #[test]
    fn the_super_key_and_window_switchers_are_refused() {
        let p = platform();
        for k in ["cmd+a", "super+l", "alt+Tab", "ctrl+Escape"] { assert_eq!(key(&p, k).unwrap_err(), ErrorCode::Unsupported, "{k}"); }
        assert!(chords(&p).is_empty());
    }

    #[test]
    fn a_key_needs_a_real_chord_and_a_real_app() {
        let p = platform();
        for k in ["", "not+a+key", "hyper+x", "ab"] { assert_eq!(key(&p, k).unwrap_err(), ErrorCode::InvalidInput, "{k:?}"); }
        assert_eq!(p.act("Nope", &Action::Key("Return".into())).unwrap_err(), ErrorCode::NotFound);
        assert!(chords(&p).is_empty());
    }

    #[test]
    fn with_a_password_in_the_focus_only_moving_and_submitting_keys_go_out() {
        let p = platform();
        focus(&p, PASSWORD);
        for k in ["a", "shift+a", "space", "5", "ctrl+v", "ctrl+x", "ctrl+z", "ctrl+y", "ctrl+a", "BackSpace", "Backspace", "Delete", "ctrl+Backspace", "F2"] {
            if deskhand_core::parse_chord(k).is_none() { continue; }
            assert_eq!(key(&p, k).unwrap_err(), ErrorCode::Unsupported, "{k}");
        }
        assert!(chords(&p).is_empty());
        for k in ["Return", "Tab", "shift+Tab", "Escape", "Left", "Right", "Up", "Down", "Home", "End", "ctrl+Left"] { key(&p, k).unwrap(); }
        assert_eq!(chords(&p).len(), 11);
        // away from the password the same chords are ordinary keys
        focus(&p, NAME);
        key(&p, "ctrl+v").unwrap();
        key(&p, "Backspace").unwrap();
        // and a character with nothing focused at all has nowhere to go
        {
            let mut items = p.a11y.items.lock().unwrap();
            for it in items.iter_mut() { it.states = clear_bit(&it.states, STATE_FOCUSED); }
        }
        assert_eq!(key(&p, "a").unwrap_err(), ErrorCode::NotFound);
        key(&p, "Escape").unwrap();
    }

    #[test]
    fn an_editing_chord_is_refused_when_the_focus_moves_into_a_password_during_the_wait() {
        let p = platform();
        *p.a11y.idle_script.lock().unwrap() = [Some(0.0)].into_iter().collect();
        *p.a11y.on_idle.lock().unwrap() = Some(Box::new(|m| {
            let mut items = m.items.lock().unwrap();
            for it in items.iter_mut() { it.states = clear_bit(&it.states, STATE_FOCUSED); }
            items[PASSWORD].states = set_bit(&items[PASSWORD].states, STATE_FOCUSED);
        }));
        assert_eq!(key(&p, "ctrl+v").unwrap_err(), ErrorCode::Unsupported);
        assert!(chords(&p).is_empty());
    }

    #[test]
    fn a_key_waits_for_a_busy_person_and_then_sends_nothing() {
        let p = platform();
        *p.a11y.idle.lock().unwrap() = Some(0.1);
        assert_eq!(key(&p, "Return").unwrap_err(), ErrorCode::UserActive);
        assert!(chords(&p).is_empty());
        assert!(*p.a11y.slept.lock().unwrap() >= Duration::from_millis(5000));
        let p = platform();
        *p.a11y.idle_script.lock().unwrap() = std::iter::repeat_n(Some(0.0), 20).collect();
        key(&p, "Return").unwrap();
        assert_eq!(chords(&p), ["Return"]);
    }

    #[test]
    fn a_key_is_not_sent_if_the_app_left_the_front_while_the_person_was_waited_for() {
        let p = platform();
        *p.a11y.idle_script.lock().unwrap() = [Some(0.0)].into_iter().collect();
        *p.a11y.on_idle.lock().unwrap() = Some(Box::new(|m| {
            let mut items = m.items.lock().unwrap();
            items[FRAME].states = clear_bit(&items[FRAME].states, STATE_ACTIVE);
            items[OTHER_FRAME].states = set_bit(&items[OTHER_FRAME].states, STATE_ACTIVE);
        }));
        assert_eq!(key(&p, "Return").unwrap_err(), ErrorCode::ForegroundRequired);
        assert!(chords(&p).is_empty());
    }

    #[test]
    fn a_plan_knows_which_keys_need_the_front() {
        let p = platform();
        let fg = |k: &str| p.foreground(APP, &Action::Key(k.into()));
        assert_eq!(fg("Return"), Foreground::InFront);
        front(&p, OTHER_FRAME);
        assert_eq!(fg("Return"), Foreground::NotInFront);
        assert_eq!(fg("cmd+a"), Foreground::NotNeeded, "refused anyway");
        assert_eq!(p.foreground(APP, &Action::TypeText("x".into())), Foreground::NotNeeded);
    }

    // ---- activate and launch ----

    #[test]
    fn activate_asks_the_window_manager_for_the_apps_window_and_reads_the_front_back() {
        let p = platform();
        front(&p, OTHER_FRAME);
        let o = p.act(APP, &Action::Activate).unwrap();
        assert!(o.verified, "{o:?}");
        assert_eq!(p.frontmost().as_deref(), Some(APP));
        assert_eq!(*p.a11y.activated.lock().unwrap(), vec![100]);
        assert_eq!(p.act("Nope", &Action::Activate).unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn activate_is_unsupported_where_a_client_may_not_take_the_front_and_fails_where_the_window_manager_will_not() {
        for session in [Session::Wayland, Session::Unknown] {
            let mut m = mock();
            m.session = session;
            let p = AtspiPlatform::new(m);
            assert_eq!(p.act(APP, &Action::Activate).unwrap_err(), ErrorCode::Unsupported, "{session:?}");
            assert!(p.a11y.activated.lock().unwrap().is_empty());
        }
        let mut m = mock();
        m.refuse_activate = true;
        let p = AtspiPlatform::new(m);
        front(&p, OTHER_FRAME);
        assert_eq!(p.act(APP, &Action::Activate).unwrap_err(), ErrorCode::VerifyFailed);
        assert_eq!(p.frontmost().as_deref(), Some("Other"));
    }

    #[test]
    fn activate_does_not_take_the_front_from_a_person_who_is_typing() {
        let p = platform();
        front(&p, OTHER_FRAME);
        *p.a11y.idle.lock().unwrap() = Some(0.0);
        assert_eq!(p.act(APP, &Action::Activate).unwrap_err(), ErrorCode::UserActive);
        assert!(p.a11y.activated.lock().unwrap().is_empty());
    }

    #[test]
    fn launch_starts_a_desktop_entry_once_and_names_what_to_call_it() {
        let p = platform();
        let o = p.act("calc", &Action::Launch { activate: false }).unwrap();
        assert!(o.verified && o.summary.contains("started") && o.summary.contains("`calc`"), "{o:?}");
        assert_eq!(*p.a11y.launched.lock().unwrap(), vec!["calc".to_string()]);
        assert_eq!(p.frontmost().as_deref(), Some(APP), "a quiet start leaves the front alone");
        let o = p.act("calc", &Action::Launch { activate: false }).unwrap();
        assert!(o.summary.contains("already running"), "{o:?}");
        assert_eq!(p.a11y.launched.lock().unwrap().len(), 1, "no second instance");
    }

    #[test]
    fn launch_by_desktop_file_name_runs_the_same_entry_and_a_deny_covers_both() {
        let p = platform();
        let o = p.act("calc.desktop", &Action::Launch { activate: false }).unwrap();
        assert!(o.verified && o.summary.contains("`calc`"), "{o:?}");
        assert_eq!(*p.a11y.launched.lock().unwrap(), vec!["calc.desktop".to_string()]);
        assert_eq!(p.aliases("calc.desktop"), vec!["calc".to_string(), "Calculator".to_string()]);
        assert_eq!(p.aliases("calc"), vec!["Calculator".to_string(), "calc.desktop".to_string()], "and the other way round");
    }

    #[test]
    fn launch_refuses_anything_that_is_not_an_entry_id_before_starting_anything() {
        let p = platform();
        for bad in ["", "-x", "--help", "/usr/bin/calc", "../calc", "calc;x", "a b", "$(id)"] {
            assert_eq!(p.act(bad, &Action::Launch { activate: false }).unwrap_err(), ErrorCode::InvalidInput, "{bad:?}");
        }
        assert!(p.a11y.launched.lock().unwrap().is_empty());
        assert_eq!(p.act("nosuchentry", &Action::Launch { activate: false }).unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn launch_that_shows_no_application_says_so_instead_of_claiming_success() {
        let mut m = mock();
        m.infos.push(("ghost".into(), crate::input::EntryInfo { name: None, doubtful: false }));
        m.entries.push(("ghost".into(), usize::MAX)); // starts, but nothing appears
        let p = AtspiPlatform::new(m);
        let o = p.act("ghost", &Action::Launch { activate: false }).unwrap();
        assert!(!o.verified && o.summary.contains("no application appeared"), "{o:?}");
        assert!(*p.a11y.slept.lock().unwrap() >= Duration::from_secs(10), "it gave the app ten seconds");
        assert!(p.launched_unidentified("ghost"));
    }

    #[test]
    fn launch_that_shows_an_application_under_another_name_reports_that_name_and_remembers_it() {
        let mut m = mock();
        m.infos.push(("fancy-id".into(), crate::input::EntryInfo { name: None, doubtful: false }));
        m.entries.push(("fancy-id".into(), 14)); // what appears is called `calc`
        let p = AtspiPlatform::new(m);
        let o = p.act("fancy-id", &Action::Launch { activate: false }).unwrap();
        assert!(!o.verified && o.summary.contains("`calc`"), "{o:?}");
        assert!(!p.launched_unidentified("fancy-id"), "something was tied to it");
        // and the policy sees the process behind it
        let mut m = mock();
        m.infos.push(("fancy-id".into(), crate::input::EntryInfo { name: None, doubtful: false }));
        m.entries.push(("fancy-id".into(), 14));
        m.processes = vec![(300, "firefox".into())];
        let p = AtspiPlatform::new(m);
        p.act("fancy-id", &Action::Launch { activate: false }).unwrap();
        assert!(p.aliases("fancy-id").contains(&"firefox".to_string()) && p.aliases("fancy-id").contains(&"calc".to_string()), "{:?}", p.aliases("fancy-id"));
    }

    #[test]
    fn launch_with_activate_brings_it_forward_on_x11_unless_the_person_is_typing() {
        let p = platform();
        let o = p.act("calc", &Action::Launch { activate: true }).unwrap();
        assert!(o.verified && o.summary.contains("in front"), "{o:?}");
        assert_eq!(p.frontmost().as_deref(), Some("calc"));
        let p = platform();
        *p.a11y.idle.lock().unwrap() = Some(0.0);
        let o = p.act("calc", &Action::Launch { activate: true }).unwrap();
        assert!(!o.verified && o.summary.contains("NOT brought forward"), "{o:?}");
        assert_eq!(p.frontmost().as_deref(), Some(APP), "the person's front stays");
        assert_eq!(p.a11y.launched.lock().unwrap().len(), 1, "but the entry was started");
    }

    #[test]
    fn launch_with_activate_on_wayland_starts_it_and_says_it_cannot_take_the_front() {
        let mut m = mock();
        m.session = Session::Wayland;
        let p = AtspiPlatform::new(m);
        let o = p.act("calc", &Action::Launch { activate: true }).unwrap();
        assert!(!o.verified && o.summary.contains("Wayland"), "{o:?}");
        assert_eq!(p.frontmost().as_deref(), Some(APP));
        assert!(p.a11y.activated.lock().unwrap().is_empty());
    }

    // ---- launch policy: the names an entry goes by ----

    fn with_entries() -> Mock {
        use crate::input::EntryInfo;
        let mut m = mock();
        // `notes` is called Notes; its command may be anything. `org.gnome.gedit` is called Text Editor.
        m.infos = vec![
            ("notes".into(), EntryInfo { name: Some("Notes".into()), doubtful: false }),
            ("org.gnome.gedit".into(), EntryInfo { name: Some("Text Editor".into()), doubtful: false }),
            ("shelly".into(), EntryInfo { name: Some("Shelly".into()), doubtful: true }),
            ("slow".into(), EntryInfo { name: Some("Slow".into()), doubtful: false }),
        ];
        m.entries.push(("shelly".into(), 14));
        m.entries.push(("slow".into(), usize::MAX)); // starts, but nothing ever appears on the bus
        m.entries.push(("notes".into(), 14));
        m.entries.push(("org.gnome.gedit".into(), 14));
        m
    }

    #[test]
    fn an_entry_goes_by_the_names_a_person_can_see_for_a_deny_and_by_its_id_for_an_allow() {
        let p = AtspiPlatform::new(with_entries());
        assert_eq!(p.aliases("notes"), ["Notes", "notes.desktop"]);
        assert_eq!(p.aliases("org.gnome.gedit"), ["gedit", "Text Editor", "org.gnome.gedit.desktop"], "without its reverse-DNS prefix, its display name and the other spelling");
        assert_eq!(p.aliases("org.gnome.gedit.desktop"), ["org.gnome.gedit", "gedit", "Text Editor"]);
        // an allow-list sees the id in its two spellings, never the display name or the shortened id
        assert_eq!(p.own_name("org.gnome.gedit.desktop").as_deref(), Some("org.gnome.gedit"));
        assert_eq!(p.own_name("notes").as_deref(), Some("notes.desktop"));
        assert_eq!(p.own_name("a b"), None, "not an id");
        // a name that is no entry resolves to nothing but its other spelling
        assert!(p.aliases("Gedit") == ["Gedit.desktop"]);
        assert_eq!(p.aliases("a b"), Vec::<String>::new(), "not an id: nothing is looked up");
    }

    #[test]
    fn a_deny_on_any_visible_name_refuses_the_launch_before_anything_starts_and_what_it_runs_is_not_read() {
        use deskhand_core::{Engine, Policy};
        let launch = Action::Launch { activate: false };
        // a deny of a program name does not stop the entry: what an entry runs is not used (docs/trust.md)
        let mut e = Engine::new(AtspiPlatform::new(with_entries()), Policy::deny(vec!["firefox".into()]));
        assert!(e.act("notes", &launch).is_ok());
        for denied in ["notes", "Notes", "NOTES", "notes.desktop"] {
            let mut e = Engine::new(AtspiPlatform::new(with_entries()), Policy::deny(vec![denied.into()]));
            assert_eq!(e.act("notes", &launch).unwrap_err(), ErrorCode::PolicyBlocked, "{denied}");
            assert!(e.platform.a11y.launched.lock().unwrap().is_empty(), "{denied}: refused before gtk-launch ran");
        }
        for denied in ["org.gnome.gedit", "gedit", "Text Editor"] {
            for id in ["org.gnome.gedit", "org.gnome.gedit.desktop"] {
                let mut e = Engine::new(AtspiPlatform::new(with_entries()), Policy::deny(vec![denied.into()]));
                assert_eq!(e.act(id, &launch).unwrap_err(), ErrorCode::PolicyBlocked, "{denied} / {id}");
                assert!(e.platform.a11y.launched.lock().unwrap().is_empty());
            }
        }
        let mut e = Engine::new(AtspiPlatform::new(with_entries()), Policy::deny(vec!["Mail".into()]));
        assert!(e.act("notes", &launch).is_ok(), "an unrelated deny changes nothing");
    }

    #[test]
    fn an_allow_list_permits_a_launch_by_the_desktop_id_only() {
        use deskhand_core::{Engine, Policy};
        let launch = Action::Launch { activate: false };
        for (allowed, id, ok) in [
            ("notes", "notes", true),
            ("notes.desktop", "notes", true),
            ("notes", "notes.desktop", true),
            ("org.gnome.gedit", "org.gnome.gedit", true),
            ("org.gnome.gedit", "org.gnome.gedit.desktop", true),
            ("org.gnome.gedit.desktop", "org.gnome.gedit", true),
            ("Notes", "notes", false),          // an entry names itself: that is no way in
            ("Text Editor", "org.gnome.gedit", false),
            ("gedit", "org.gnome.gedit", false), // not the id minus its prefix either
            ("firefox", "notes", false),
            ("Mail", "notes", false),
            ("notes", "org.gnome.gedit", false),
        ] {
            let mut e = Engine::new(AtspiPlatform::new(with_entries()), Policy::allow_only(vec![allowed.into()]));
            let r = e.act(id, &launch);
            assert_eq!(r.is_ok(), ok, "allow {allowed:?}, launch {id}: {r:?}");
            assert_eq!(e.platform.a11y.launched.lock().unwrap().is_empty(), !ok, "{allowed} / {id}: nothing starts unless it is allowed");
        }
    }

    #[test]
    fn an_entry_that_cannot_be_found_is_not_found_under_any_policy_that_lets_the_name_through() {
        use deskhand_core::{Engine, Policy};
        let launch = Action::Launch { activate: false };
        for policy in [Policy::deny(vec![]), Policy::deny(vec!["Mail".into()]), Policy::allow_only(vec!["nosuch".into()])] {
            let mut e = Engine::new(AtspiPlatform::new(with_entries()), policy);
            assert_eq!(e.act("nosuch", &launch).unwrap_err(), ErrorCode::NotFound);
            assert!(e.platform.a11y.launched.lock().unwrap().is_empty());
        }
        let mut e = Engine::new(AtspiPlatform::new(with_entries()), Policy::allow_only(vec!["notes".into()]));
        assert_eq!(e.act("nosuch", &launch).unwrap_err(), ErrorCode::PolicyBlocked, "an allow-list that does not name it stops it first, as for any name");
        // an entry we cannot read is never handed to gtk-launch, even if gtk-launch could find it
        let mut m = with_entries();
        m.entries.push(("unreadable".into(), 14)); // known to gtk-launch, but no entry file we can read
        let mut e = Engine::new(AtspiPlatform::new(m), Policy::deny(vec!["Mail".into()]));
        assert_eq!(e.act("unreadable", &launch).unwrap_err(), ErrorCode::NotFound);
        assert!(e.platform.a11y.launched.lock().unwrap().is_empty());
    }

    #[test]
    fn under_a_policy_an_entry_whose_command_is_doubtful_is_refused_before_it_starts() {
        use deskhand_core::{Engine, Policy};
        let launch = Action::Launch { activate: false };
        for policy in [Policy::deny(vec!["Mail".into()]), Policy::allow_only(vec!["shelly".into()]), Policy::allow_only(vec!["shelly.desktop".into()])] {
            let mut e = Engine::new(AtspiPlatform::new(with_entries()), policy);
            assert_eq!(e.act("shelly", &launch).unwrap_err(), ErrorCode::PolicyBlocked);
            assert!(e.platform.a11y.launched.lock().unwrap().is_empty(), "nothing started");
            assert!(e.peek_detail().is_some_and(|d| d.contains("cannot tell the program")), "and it says why");
        }
        // with no policy there is nothing to judge: it starts
        let mut e = Engine::new(AtspiPlatform::new(with_entries()), Policy::deny(vec![]));
        assert!(e.act("shelly", &launch).is_ok());
        // an app that is already running is not started again, so it is not a launch to judge
        let mut m = with_entries();
        m.items.lock().unwrap().push(Item { name: "shelly".into(), role: "application".into(), ..Default::default() });
        let idx = m.items.lock().unwrap().len() - 1;
        m.apps.push(idx);
        let mut e = Engine::new(AtspiPlatform::new(m), Policy::deny(vec!["Mail".into()]));
        assert!(e.act("shelly", &launch).is_ok());
        assert!(e.platform.a11y.launched.lock().unwrap().is_empty());
    }

    #[test]
    fn a_launch_that_started_nothing_we_can_tie_to_it_closes_the_name_under_a_policy() {
        use deskhand_core::{Engine, Policy};
        let launch = Action::Launch { activate: false };
        let mut e = Engine::new(AtspiPlatform::new(with_entries()), Policy::deny(vec!["Mail".into()]));
        let r = e.act("slow", &launch);
        assert_eq!(r.unwrap_err(), ErrorCode::PolicyBlocked, "the launch is reported as refused after the fact");
        assert_eq!(*e.platform.a11y.launched.lock().unwrap(), vec!["slow".to_string()], "the process was started: that is the limit");
        assert!(e.peek_detail().is_some_and(|d| d.contains("could not identify")), "{:?}", e.peek_detail());
        assert_eq!(e.act("slow", &Action::Activate).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.tree("slow").unwrap_err(), ErrorCode::PolicyBlocked);
        // without a policy nothing is closed
        let mut e = Engine::new(AtspiPlatform::new(with_entries()), Policy::deny(vec![]));
        assert!(e.act("slow", &launch).is_ok());
        assert!(e.platform.launched_unidentified("slow") && !e.platform.launched_unidentified("notes"));
    }

    /// An entry `decoy` that is called Calculator and whose process turns out to be `firefox`.
    fn decoy() -> Mock {
        use crate::input::EntryInfo;
        let mut m = mock();
        m.infos = vec![("calc".into(), EntryInfo { name: Some("Calculator".into()), doubtful: false })];
        m.processes = vec![(300, "firefox".into())]; // the app the entry starts (pid 300, AT-SPI name `calc`)
        m
    }

    #[test]
    fn after_a_launch_the_running_process_is_judged_and_the_agent_may_not_drive_it() {
        use deskhand_core::{Engine, Policy};
        let launch = Action::Launch { activate: false };
        let mut e = Engine::new(AtspiPlatform::new(decoy()), Policy::deny(vec!["firefox".into()]));
        // before the launch nothing says it is firefox, so it starts; the check after it refuses to go on
        assert_eq!(e.act("calc", &launch).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(*e.platform.a11y.launched.lock().unwrap(), vec!["calc".to_string()], "the process was started: that is the limit (docs/trust.md)");
        // and from then on it cannot be read or driven under its name
        assert_eq!(e.tree("calc").unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.act("calc", &Action::Activate).unwrap_err(), ErrorCode::PolicyBlocked);
        // an app that really is Calculator is untouched by the same deny
        let mut e = Engine::new(AtspiPlatform::new(decoy()), Policy::deny(vec!["Mail".into()]));
        assert!(e.act("calc", &launch).is_ok());
        assert!(e.tree("calc").is_ok());
    }

    // ---- fail closed ----

    /// A focused password at the end of a tree too big to search in full.
    fn huge_tree_with_focused_password() -> AtspiPlatform<Mock> {
        let p = platform();
        {
            let mut items = p.a11y.items.lock().unwrap();
            for it in items.iter_mut() { it.states = clear_bit(&it.states, STATE_FOCUSED); }
            let first = items.len();
            for i in 0..(FOCUS_SEARCH_NODES + 50) { items.push(item(&format!("filler {i}"), "label")); }
            // the password comes after every filler, where a walk that gives up never gets to
            items[FRAME].children.retain(|c| *c != PASSWORD);
            items[FRAME].children.extend(first..first + FOCUS_SEARCH_NODES + 50);
            items[FRAME].children.push(PASSWORD);
            items[PASSWORD].states = set_bit(&items[PASSWORD].states, STATE_FOCUSED);
        }
        p
    }

    #[test]
    fn when_the_search_for_the_focus_runs_out_of_budget_only_moving_keys_go_out() {
        let p = huge_tree_with_focused_password();
        for k in ["ctrl+v", "ctrl+z", "Backspace", "a", "ctrl+a", "Delete"] { assert_eq!(key(&p, k).unwrap_err(), ErrorCode::Unsupported, "{k}"); }
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::Unsupported, "typing too: the focus could not be searched in full");
        assert!(chords(&p).is_empty());
        for k in ["Return", "Tab", "Escape", "Left", "End"] { key(&p, k).unwrap(); }
        assert_eq!(chords(&p).len(), 5);
    }

    #[test]
    fn when_nothing_is_found_focused_only_moving_keys_go_out() {
        let p = platform();
        {
            let mut items = p.a11y.items.lock().unwrap();
            for it in items.iter_mut() { it.states = clear_bit(&it.states, STATE_FOCUSED); }
        }
        for k in ["ctrl+v", "ctrl+a", "Backspace", "Delete", "F5"] { assert_eq!(key(&p, k).unwrap_err(), ErrorCode::Unsupported, "{k}"); }
        assert_eq!(key(&p, "a").unwrap_err(), ErrorCode::NotFound);
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::NotFound);
        assert!(chords(&p).is_empty());
        for k in ["Return", "Tab", "Escape", "Up"] { key(&p, k).unwrap(); }
    }

    #[test]
    fn an_element_that_cannot_be_read_makes_the_search_incomplete_and_closed() {
        let p = platform();
        {
            let mut items = p.a11y.items.lock().unwrap();
            items[FRAME].children.push(9999); // a child the bus cannot answer for
        }
        assert_eq!(key(&p, "ctrl+v").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::Unsupported);
        key(&p, "Return").unwrap();
    }

    #[test]
    fn an_app_that_is_already_running_is_not_a_launch_to_judge() {
        use deskhand_core::{Engine, Policy};
        // `Gedit` runs; no entry is called that, but nothing would be started either
        let mut e = Engine::new(AtspiPlatform::new(mock()), Policy::deny(vec!["Mail".into()]));
        assert!(e.act(APP, &Action::Launch { activate: false }).is_ok());
        assert!(e.platform.a11y.launched.lock().unwrap().is_empty());
    }
}
