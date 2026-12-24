//! `Perform`, `TypeText`, `Key`, `Launch` and `Activate` on Windows, written against the `Uia` trait.
//!
//! Two kinds of delivery, and the rule that separates them:
//! - **UI Automation patterns** (`Perform`, and `TypeText` when the focused control has a `ValuePattern`)
//!   reach a window in the background and move no pointer and press no key. Read back wherever the pattern
//!   lets us.
//! - **`SendInput`** (`Key`, and `TypeText` for controls with no usable pattern) has no target: the events
//!   go to whatever window is in the foreground. So it is sent only when the app *is* the foreground app
//!   (`foreground_gate`), only once the person has been idle (`yield_to_human`), and the check is made
//!   again after the wait, because what was read before a wait of seconds is not trusted after it.
//!
//! Passwords: typing into a password control, and plain characters while one has the focus, are refused.
use crate::input::{launch_name, modifier_releases, plan_chord, splice_utf16, type_batches, utf16_range};
use crate::model::{El, Uia, UiaPlatform};
use crate::roles;
use deskhand_core::{foreground_gate, parse_chord, password_safe_chord, same_number, snippet, step_value, yield_then_gate_then_send, yield_to_human_with, ErrorCode, Outcome, Step, Verb};
use std::cell::Cell;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(40);

/// A number the way a person would write it: `6`, not `6.0`.
fn num(n: f64) -> String { format!("{n}") }

impl<B: Uia + 'static> UiaPlatform<B> {
    /// Hold until the person has stopped using the keyboard and mouse (at most five seconds). The time
    /// waited is counted from the sleeps, so a mock transport with no real sleep still ends.
    fn wait_for_human(&self) -> Result<(), ErrorCode> {
        let waited = Cell::new(Duration::ZERO);
        yield_to_human_with(|| self.uia.idle_secs(), || waited.get(), |d| { self.uia.sleep(d); waited.set(waited.get() + d); })
    }

    /// Replace a range of a control's text (`len` UTF-16 units from `at`, `None`: to the end) with `text`, and say how it was
    /// delivered; `want` is the whole value that results, which the pattern path writes instead. A classic Win32 edit control gets
    /// window messages, which reach it in the background and leave the caret after the new text; the pattern is for everything else,
    /// and for a control that did not take the messages. (UI Automation's proxy for a classic control brings its window forward on a
    /// pattern write: `Uia::replace_text_quiet`.) A fallback after a message that timed out can write the text twice if the window
    /// was only slow; the read-back then fails rather than claiming the wrong value.
    pub(crate) fn write_range(&self, el: &El, old: &str, at: usize, len: Option<usize>, text: &str, want: &str) -> Result<&'static str, ErrorCode> {
        if self.uia.replace_text_quiet(el, at, len, text).is_ok() {
            // a message cannot be taken back, and an edit that cut the text (or took it wrongly) must not be left without the old
            // one: if what it holds is neither the new value nor the old, put the old back (by message, else by the pattern)
            match self.uia.value(el) {
                Some(v) if v != want && v != old => {
                    let back = self.uia.replace_text_quiet(el, 0, None, old).is_ok() && self.uia.value(el).as_deref() == Some(old);
                    if !back { let _ = self.uia.set_value(el, old); }
                }
                _ => {}
            }
            return Ok("message");
        }
        self.uia.set_value(el, want).map(|()| "ax")
    }

    /// The control of `app` that has the keyboard focus, unless it is a password.
    fn typing_target(&self, app: &str) -> Result<El, ErrorCode> {
        let el = self.uia.focused(app).ok_or(ErrorCode::NotFound)?;
        if self.uia.is_password(&el) { return Err(ErrorCode::Unsupported); } // passwords are for the person
        Ok(el)
    }

    /// The control a chord goes to: the focused one. A character with nothing focused has nowhere to go; and
    /// with a password focused only moving and submitting keys are allowed (no typing, pasting, cutting,
    /// undoing or deleting: see `password_safe_chord`).
    fn key_target(&self, app: &str, chord: &deskhand_core::Chord) -> Result<Option<El>, ErrorCode> {
        match self.uia.focused(app) {
            Some(el) if self.uia.is_password(&el) && !password_safe_chord(chord) => Err(ErrorCode::Unsupported),
            None if chord.types_text() => Err(ErrorCode::NotFound),
            other => Ok(other),
        }
    }

    /// Ask for the app's top window to come forward, and read the foreground window to see whether it did.
    fn bring_forward(&self, name: &str) -> bool {
        if self.uia.foreground().as_deref() == Some(name) { return true; }
        let Some(w) = self.uia.windows(name).ok().and_then(|w| w.into_iter().next()) else { return false };
        if self.uia.activate_window(&w).is_err() { return false; }
        for _ in 0..5 {
            if self.uia.foreground().as_deref() == Some(name) { return true; }
            self.uia.sleep(POLL);
        }
        false
    }

    pub(crate) fn activate(&self, app: &str) -> Result<Outcome, ErrorCode> {
        if self.uia.windows(app)?.is_empty() { return Err(ErrorCode::NotFound); }
        self.wait_for_human()?; // taking the front while the person is typing would send their keystrokes elsewhere
        if self.bring_forward(app) {
            Ok(Outcome::new(format!("{app} is in front; verified"), true).with_delivery("os"))
        } else {
            // Windows only lets the foreground process hand the foreground on; the taskbar button flashes instead
            Err(ErrorCode::VerifyFailed)
        }
    }

    /// Start a program by name (a validated bare name: see `launch_name`), unless an app of that name is
    /// already running. Found the way `CreateProcess` finds a program: the system folders and `PATH`, never
    /// the current directory. With `activate` the app is then brought forward, if the person is not typing.
    pub(crate) fn launch(&self, app: &str, activate: bool) -> Result<Outcome, ErrorCode> {
        let (program, name) = launch_name(app).ok_or(ErrorCode::InvalidInput)?;
        let running = |p: &Self| p.uia.windows(&name).map(|w| !w.is_empty()).unwrap_or(false);
        let was_running = running(self);
        let pid = if was_running { None } else { Some(self.uia.spawn(&program)?) };
        let mut up = was_running;
        for _ in 0..100 {
            if up { break; }
            self.uia.sleep(Duration::from_millis(100));
            up = running(self);
        }
        let how = match pid { None => "was already running".to_string(), Some(p) => format!("started (pid {p})") };
        if !up {
            // A program may run under another name (a launcher that hands over to the real app), or have no
            // window at all: say so rather than claim it is there.
            return Ok(Outcome::new(format!("{app} {how}, but no window of an app called `{name}` appeared within 10 s; read list_apps for the name it runs under"), false).with_delivery("os"));
        }
        if !activate {
            return Ok(Outcome::new(format!("{app} {how}; use `{name}` as the app name afterwards"), true).with_delivery("os"));
        }
        // never pull the front from under someone who is typing; the app is started either way
        if self.wait_for_human().is_err() {
            return Ok(Outcome::new(format!("{app} {how}; NOT brought forward because you are using the keyboard or mouse; use `{name}` as the app name afterwards"), false).with_delivery("os"));
        }
        let front = self.bring_forward(&name);
        Ok(Outcome::new(format!("{app} {how} as `{name}`; {}", if front { "in front; verified" } else { "could not be brought to the front" }), front).with_delivery("os"))
    }

    pub(crate) fn perform(&self, app: &str, id: &str, verb: &Verb) -> Result<Outcome, ErrorCode> {
        let el = self.resolve(app, id)?;
        match verb {
            Verb::ScrollToVisible => {
                let before = self.uia.bounds(&el);
                self.uia.scroll_into_view(&el)?;
                self.uia.sleep(Duration::from_millis(60)); // scrolling animates
                let moved = self.uia.bounds(&el) != before;
                Ok(if moved {
                    Outcome::new(format!("scrolled {id} into view; its position changed; verified"), true)
                } else {
                    Outcome::new(format!("asked {id} to scroll into view; its position did not change (already visible, or not scrollable)"), false)
                }.with_delivery("ax"))
            }
            Verb::Focus => {
                // `SetFocus` on an element of a background app brings its window forward (seen live, R5.2): the app must be in front
                // already, or the engine's `--foreground` rule has brought it there for this one action
                foreground_gate(app, self.uia.foreground().as_deref())?;
                self.uia.set_focus(&el)?;
                match self.uia.has_focus(&el) {
                    Some(true) => Ok(Outcome::new(format!("focused {id}; verified"), true).with_delivery("ax")),
                    Some(false) => Err(ErrorCode::VerifyFailed),
                    None => Ok(Outcome::new(format!("focused {id}; not read back"), false).with_delivery("ax")),
                }
            }
            Verb::ShowMenu => {
                // UI Automation has no "context menu" pattern; what it can open is an element's own menu
                // or drop-down, through ExpandCollapse.
                self.uia.expand(&el)?;
                for _ in 0..4 {
                    match self.uia.is_expanded(&el) {
                        Some(true) => return Ok(Outcome::new(format!("expanded {id}; its menu is open; verified"), true).with_delivery("ax")),
                        Some(false) => self.uia.sleep(POLL),
                        None => return Ok(Outcome::new(format!("asked {id} to show its menu; not read back"), false).with_delivery("ax")),
                    }
                }
                Err(ErrorCode::VerifyFailed)
            }
            Verb::Scroll { .. } => Err(ErrorCode::Unsupported),
            Verb::Increment | Verb::Decrement => {
                let up = *verb == Verb::Increment;
                let word = if up { "incremented" } else { "decremented" };
                let r = self.uia.range(&el).ok_or(ErrorCode::Unsupported)?;
                if r.read_only { return Err(ErrorCode::Unsupported); }
                let target = match step_value(r.value, r.min, r.max, r.small_change, up) {
                    Step::To(v) => v,
                    Step::AtLimit => return Ok(Outcome::new(format!("{id} is at its {} ({}); nothing to {}", if up { "maximum" } else { "minimum" }, num(r.value), if up { "increment" } else { "decrement" }), false).with_delivery("ax")),
                    Step::Unsteppable => return Err(ErrorCode::Unsupported),
                };
                self.uia.set_range(&el, target)?;
                for _ in 0..4 {
                    match self.uia.range(&el) {
                        Some(now) if same_number(now.value, target) => {
                            return Ok(Outcome::new(format!("{word} {id}; value {} -> {}; verified", num(r.value), num(now.value)), true)
                                .with_diff(num(r.value), num(now.value)).with_delivery("ax"));
                        }
                        Some(now) if !same_number(now.value, r.value) => return Err(ErrorCode::VerifyFailed), // it changed, but not as asked
                        _ => self.uia.sleep(POLL),
                    }
                }
                Err(ErrorCode::VerifyFailed) // the write was accepted and nothing happened
            }
            Verb::Select { start, len } => {
                if self.uia.is_password(&el) { return Err(ErrorCode::Unsupported); }
                let text = self.uia.value(&el).ok_or(ErrorCode::Unsupported)?;
                let (loc, units, picked) = utf16_range(&text, *start, *len).ok_or(ErrorCode::InvalidInput)?;
                self.uia.select_text(&el, loc, units)?;
                if *len == 0 {
                    return Ok(match self.uia.selection(&el) {
                        Some((s, 0)) if s == loc => Outcome::new(format!("put the caret at character {start} of {id}; verified"), true),
                        Some(_) => return Err(ErrorCode::VerifyFailed),
                        None => Outcome::new(format!("put the caret at character {start} of {id}; not read back"), false),
                    }.with_delivery("ax"));
                }
                match self.uia.selected_text(&el) {
                    Some(t) if t == picked => Ok(Outcome::new(format!("selected characters {start}..{} of {id}; verified", start + len), true).with_diff("", snippet(&picked, 200)).with_delivery("ax")),
                    Some(_) => Err(ErrorCode::VerifyFailed),
                    None => Ok(Outcome::new(format!("selected characters {start}..{} of {id}; the control does not report its selection, so not read back", start + len), false).with_delivery("ax")),
                }
            }
        }
    }

    /// Insert text where the app's caret is. First through the focused control's `ValuePattern` (read back
    /// exactly), which needs no foreground; else as Unicode key events, which need the app in front.
    pub(crate) fn type_text(&self, app: &str, text: &str) -> Result<Outcome, ErrorCode> {
        if text.is_empty() { return Err(ErrorCode::InvalidInput); }
        let batches = type_batches(text).ok_or(ErrorCode::InvalidInput)?; // a stray control character is refused before anything moves
        if self.uia.windows(app)?.is_empty() { return Err(ErrorCode::NotFound); }
        self.typing_target(app)?;
        self.wait_for_human()?;
        let el = self.typing_target(app)?; // what had the focus before the wait may not any more
        let n = text.chars().count();
        // tier 1: the control takes a whole new value (plain edit controls; a rich document would lose its
        // formatting), the caret is known, and the text has no line breaks (a plain edit wants CR LF)
        if self.uia.control_type(&el) == roles::EDIT && self.uia.can_value(&el) && !text.chars().any(char::is_control) {
            if let Some(old) = self.uia.value(&el) {
                // an empty control has its caret at 0 whatever it says
                let caret = self.uia.selection(&el).or_else(|| old.is_empty().then_some((0, 0)));
                if let Some((want, at, len)) = caret.and_then(|(at, len)| splice_utf16(&old, at, len, text).map(|w| (w, at, len))) {
                    if let Ok(delivery) = self.write_range(&el, &old, at, Some(len), text, &want) {
                        match self.uia.value(&el) {
                            Some(v) if v == want => {
                                return Ok(Outcome::new(format!("typed {n} characters at the caret; verified"), true)
                                    .with_diff(snippet(&old, 200), snippet(&v, 200)).with_delivery(delivery));
                            }
                            Some(v) if v != old => return Err(ErrorCode::VerifyFailed), // it changed, but not as asked
                            _ => {} // ignored: fall through to key events
                        }
                    }
                }
            }
        }
        // tier 2: key events, only to the foreground app, a batch at a time, the person looked for before each
        let before = self.uia.value(&el);
        for batch in &batches {
            yield_then_gate_then_send(
                || self.wait_for_human(),
                || { foreground_gate(app, self.uia.foreground().as_deref())?; self.typing_target(app).map(|_| ()) },
                |()| self.uia.send_keys(batch),
            )?;
            self.uia.sleep(Duration::from_millis(4));
        }
        self.uia.sleep(Duration::from_millis(40));
        let after = self.uia.value(&el);
        let needle = text.trim_end_matches(['\n', '\r']);
        Ok(match (before, after) {
            (Some(o), Some(v)) if v != o && v.contains(needle) =>
                Outcome::new(format!("typed {n} characters as key events; the value now contains them; verified"), true).with_diff(snippet(&o, 200), snippet(&v, 200)),
            (Some(_), Some(_)) => Outcome::new(format!("typed {n} characters as key events; the value does not show them (the app may have ignored the input)"), false),
            _ => Outcome::new(format!("typed {n} characters as key events; the control has no readable value, so not read back"), false),
        }.with_delivery("event"))
    }

    /// Press one key or chord in the app, which must be the foreground app. The effect of a key cannot be
    /// read back in general, so the result says so; if the focused control's value changed it says that.
    pub(crate) fn press_key(&self, app: &str, spec: &str) -> Result<Outcome, ErrorCode> {
        let chord = parse_chord(spec).ok_or(ErrorCode::InvalidInput)?;
        let events = plan_chord(&chord)?; // the Windows key and window switchers are refused here
        if self.uia.windows(app)?.is_empty() { return Err(ErrorCode::NotFound); }
        // refuse a background app at once, without making the person wait first; checked again after the wait
        foreground_gate(app, self.uia.foreground().as_deref())?;
        self.key_target(app, &chord)?; // refused at once, before anyone is waited for
        // what the control held at the moment of sending, read after the wait, is what the effect is compared with
        let (target, before) = yield_then_gate_then_send(
            || self.wait_for_human(),
            || {
                foreground_gate(app, self.uia.foreground().as_deref())?;
                let target = self.key_target(app, &chord)?; // the focus may have moved while the person was waited for
                let before = target.as_ref().and_then(|e| self.uia.value(e));
                Ok((target, before))
            },
            |checked| {
                self.uia.send_keys(&events).inspect_err(|_| {
                    // a chord that only half arrived must not leave a modifier held under the person's next key
                    let _ = self.uia.send_keys(&modifier_releases(chord.mods));
                })?;
                Ok(checked)
            },
        )?;
        self.uia.sleep(Duration::from_millis(40));
        let after = target.as_ref().and_then(|e| self.uia.value(e));
        let changed = matches!((&before, &after), (Some(b), Some(a)) if a != b);
        let mut o = Outcome::new(
            if changed { format!("pressed {spec}; the focused control's value changed; effect otherwise not read back") } else { format!("pressed {spec}; effect not read back") },
            false,
        ).with_delivery("event");
        if let (true, Some(b), Some(a)) = (changed, before, after) { o = o.with_diff(snippet(&b, 200), snippet(&a, 200)); }
        Ok(o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{KeyCode, KeyEvent};
    use crate::model::mock::{Item, Mock};
    use crate::model::RangeInfo;
    use crate::roles::{BUTTON, COMBO_BOX, DOCUMENT, EDIT, GROUP, SLIDER, TEXT, WINDOW};
    use deskhand_core::{Action, Bounds, Foreground, Platform};

    const APP: &str = "Notepad";
    // item indexes (ids are "0.<n-1>" below the window)
    const WIN: usize = 0;
    const SAVE: usize = 1;
    const BODY: usize = 2;
    const NAME: usize = 3;
    const PASSWORD: usize = 4;
    const VOLUME: usize = 5;
    const FAR_ROW: usize = 6;
    const COMBO: usize = 7;
    const RICH: usize = 8;
    const PLAIN: usize = 9;
    const LOCKED_SLIDER: usize = 10;
    const LABEL: usize = 11;
    const OTHER_WIN: usize = 12;
    const CALC_WIN: usize = 13;

    fn id(i: usize) -> String { format!("0.{}", i - 1) }
    fn item(name: &str, control: u32) -> Item { Item { name: name.into(), control, ..Item::default() } }
    fn edit(name: &str, value: &str) -> Item { Item { can_value: true, value: Some(value.into()), focusable: true, ..item(name, EDIT) } }

    fn range(value: f64) -> Option<RangeInfo> { Some(RangeInfo { value, min: 0.0, max: 10.0, small_change: 1.0, read_only: false }) }

    fn mock() -> Mock {
        let items = vec![
            Item { children: (1..=11).collect(), rect: Some(Bounds::new(0, 0, 800, 600)), ..item("Doc", WINDOW) },       // 0
            Item { can_invoke: true, focusable: true, ..item("Save", BUTTON) },                                          // 1
            Item { multiline: true, selection: Some((5, 0)), ..edit("Body", "héllo") },                                  // 2
            edit("Name", ""),                                                                                            // 3
            Item { password: true, ..edit("Password", "not-a-secret") },                                                       // 4
            Item { range: range(5.0), focusable: true, ..item("Volume", SLIDER) },                                       // 5
            Item { scrollable: true, rect: Some(Bounds::new(10, 900, 100, 20)), ..item("Far row", TEXT) },               // 6
            Item { expand: Some(false), focusable: true, ..item("Combo", COMBO_BOX) },                                   // 7
            Item { control: DOCUMENT, selection: Some((4, 0)), ..edit("Rich", "rich") },                                 // 8
            Item { control: GROUP, ..edit("Plain", "text") },                                                            // 9  a control with a value but no caret info
            Item { range: Some(RangeInfo { read_only: true, ..range(3.0).unwrap() }), ..item("Locked", SLIDER) },       // 10
            item("Status", TEXT),                                                                                        // 11
            item("OtherWin", WINDOW),                                                                                    // 12
            item("CalcWin", WINDOW),                                                                                     // 13
        ];
        let mut m = Mock::new(items, vec![(APP.into(), vec![WIN]), ("Other".into(), vec![OTHER_WIN])]);
        m.programs = vec![("calc".into(), "calc".into(), CALC_WIN), ("calc.exe".into(), "calc".into(), CALC_WIN)];
        *m.foreground.lock().unwrap() = Some(APP.into());
        m
    }

    fn platform() -> UiaPlatform<Mock> { UiaPlatform::new(mock()) }
    fn focus(p: &UiaPlatform<Mock>, i: usize) { *p.uia.focus.lock().unwrap() = Some(i); }
    fn value(p: &UiaPlatform<Mock>, i: usize) -> Option<String> { p.uia.item(i).unwrap().value }
    fn sent(p: &UiaPlatform<Mock>) -> usize { p.uia.sent.lock().unwrap().iter().map(Vec::len).sum() }
    fn perform(p: &UiaPlatform<Mock>, i: usize, v: Verb) -> Result<Outcome, ErrorCode> { p.act(APP, &Action::Perform(deskhand_core::ElementId(id(i)), v)) }
    fn typed(p: &UiaPlatform<Mock>, t: &str) -> Result<Outcome, ErrorCode> { p.act(APP, &Action::TypeText(t.into())) }
    fn key(p: &UiaPlatform<Mock>, k: &str) -> Result<Outcome, ErrorCode> { p.act(APP, &Action::Key(k.into())) }

    // ---- perform ----

    #[test]
    fn scrolling_into_view_is_verified_by_the_element_moving() {
        let p = platform();
        let o = perform(&p, FAR_ROW, Verb::ScrollToVisible).unwrap();
        assert!(o.verified && o.summary.contains("position changed"), "{o:?}");
        assert_eq!(p.uia.item(FAR_ROW).unwrap().rect.unwrap().y, 0);
        let again = perform(&p, FAR_ROW, Verb::ScrollToVisible).unwrap();
        assert!(!again.verified, "already in view: nothing moved, nothing claimed: {again:?}");
        assert_eq!(perform(&p, SAVE, Verb::ScrollToVisible).unwrap_err(), ErrorCode::Unsupported, "no ScrollItemPattern");
    }

    #[test]
    fn focus_is_verified_by_reading_the_focus_back() {
        let p = platform();
        let o = perform(&p, NAME, Verb::Focus).unwrap();
        assert!(o.verified, "{o:?}");
        assert_eq!(*p.uia.focus.lock().unwrap(), Some(NAME));
        assert_eq!(perform(&p, LABEL, Verb::Focus).unwrap_err(), ErrorCode::Unsupported, "a label cannot take the focus");
        let mut m = mock();
        m.swallow_focus = true;
        assert_eq!(perform(&UiaPlatform::new(m), NAME, Verb::Focus).unwrap_err(), ErrorCode::VerifyFailed, "a focus that did not take is not a success");
    }

    #[test]
    fn show_menu_expands_and_checks_the_state() {
        let p = platform();
        let o = perform(&p, COMBO, Verb::ShowMenu).unwrap();
        assert!(o.verified, "{o:?}");
        assert_eq!(p.uia.item(COMBO).unwrap().expand, Some(true));
        assert_eq!(perform(&p, SAVE, Verb::ShowMenu).unwrap_err(), ErrorCode::Unsupported, "nothing to expand");
        let mut m = mock();
        m.swallow_expand = true;
        let p = UiaPlatform::new(m);
        assert_eq!(perform(&p, COMBO, Verb::ShowMenu).unwrap_err(), ErrorCode::VerifyFailed);
        assert!(*p.uia.slept.lock().unwrap() <= Duration::from_millis(400), "the wait for it to open is bounded");
    }

    #[test]
    fn increment_and_decrement_step_by_the_small_change_and_read_back() {
        let p = platform();
        let o = perform(&p, VOLUME, Verb::Increment).unwrap();
        assert!(o.verified && o.summary.contains("5 -> 6"), "{o:?}");
        assert_eq!((o.before.as_deref(), o.after.as_deref()), (Some("5"), Some("6")));
        perform(&p, VOLUME, Verb::Decrement).unwrap();
        perform(&p, VOLUME, Verb::Decrement).unwrap();
        assert_eq!(p.uia.range(&VOLUME.to_string()).unwrap().value, 4.0);
        // the limits: no write, no verified claim
        p.uia.items.lock().unwrap()[VOLUME].range = range(10.0);
        let o = perform(&p, VOLUME, Verb::Increment).unwrap();
        assert!(!o.verified && o.summary.contains("maximum"), "{o:?}");
        assert_eq!(p.uia.range(&VOLUME.to_string()).unwrap().value, 10.0);
        p.uia.items.lock().unwrap()[VOLUME].range = range(0.0);
        assert!(perform(&p, VOLUME, Verb::Decrement).unwrap().summary.contains("minimum"));
    }

    #[test]
    fn increment_is_refused_where_it_cannot_work_and_fails_where_it_did_not() {
        let p = platform();
        assert_eq!(perform(&p, SAVE, Verb::Increment).unwrap_err(), ErrorCode::Unsupported, "no RangeValuePattern");
        assert_eq!(perform(&p, LOCKED_SLIDER, Verb::Increment).unwrap_err(), ErrorCode::Unsupported, "read-only");
        assert_eq!(p.uia.range(&LOCKED_SLIDER.to_string()).unwrap().value, 3.0);
        p.uia.items.lock().unwrap()[VOLUME].range = Some(RangeInfo { small_change: 0.0, ..range(5.0).unwrap() });
        assert_eq!(perform(&p, VOLUME, Verb::Increment).unwrap_err(), ErrorCode::Unsupported, "no step to take");
        let mut m = mock();
        m.swallow_range = true;
        assert_eq!(perform(&UiaPlatform::new(m), VOLUME, Verb::Increment).unwrap_err(), ErrorCode::VerifyFailed, "a write that changed nothing");
        let mut m = mock();
        m.corrupt_range = true;
        assert_eq!(perform(&UiaPlatform::new(m), VOLUME, Verb::Increment).unwrap_err(), ErrorCode::VerifyFailed, "a write that landed elsewhere");
    }

    #[test]
    fn select_counts_characters_not_utf16_units_and_reads_the_selection_back() {
        let p = platform();
        p.uia.items.lock().unwrap()[BODY].value = Some("a\u{1F600}bc".into());
        let o = perform(&p, BODY, Verb::Select { start: 2, len: 2 }).unwrap();
        assert!(o.verified && o.summary.contains("2..4"), "{o:?}");
        assert_eq!(p.uia.item(BODY).unwrap().selection, Some((3, 2)), "after the emoji's two units");
        let o = perform(&p, BODY, Verb::Select { start: 1, len: 1 }).unwrap();
        assert!(o.verified, "{o:?}");
        assert_eq!(p.uia.item(BODY).unwrap().selection, Some((1, 2)), "the emoji is two units long");
        assert_eq!(o.after.as_deref(), Some("\u{1F600}"));
        let o = perform(&p, BODY, Verb::Select { start: 4, len: 0 }).unwrap();
        assert!(o.verified && o.summary.contains("caret"), "{o:?}");
        assert_eq!(p.uia.item(BODY).unwrap().selection, Some((5, 0)));
    }

    #[test]
    fn select_refuses_what_it_should_and_fails_what_did_not_stick() {
        let p = platform();
        assert_eq!(perform(&p, BODY, Verb::Select { start: 3, len: 5 }).unwrap_err(), ErrorCode::InvalidInput, "past the end");
        assert_eq!(perform(&p, PASSWORD, Verb::Select { start: 0, len: 2 }).unwrap_err(), ErrorCode::Unsupported, "passwords are not selectable by an agent");
        assert_eq!(perform(&p, NAME, Verb::Select { start: 0, len: 0 }).unwrap_err(), ErrorCode::Unsupported, "no TextPattern");
        assert_eq!(perform(&p, SAVE, Verb::Select { start: 0, len: 0 }).unwrap_err(), ErrorCode::Unsupported, "no value to select in");
        let mut m = mock();
        m.swallow_select = true;
        let p = UiaPlatform::new(m);
        assert_eq!(perform(&p, BODY, Verb::Select { start: 0, len: 3 }).unwrap_err(), ErrorCode::VerifyFailed);
        assert_eq!(perform(&p, BODY, Verb::Select { start: 1, len: 0 }).unwrap_err(), ErrorCode::VerifyFailed, "a caret that did not move");
    }

    #[test]
    fn perform_resolves_ids_like_every_other_action() {
        let p = platform();
        let go = |i: &str| p.act(APP, &Action::Perform(deskhand_core::ElementId(i.into()), Verb::Focus));
        assert_eq!(go("9.9").unwrap_err(), ErrorCode::NotFound);
        assert_eq!(go("a.b").unwrap_err(), ErrorCode::InvalidInput);
        assert_eq!(p.act("Nope", &Action::Perform(deskhand_core::ElementId("0".into()), Verb::Focus)).unwrap_err(), ErrorCode::NotFound);
    }

    // ---- type_text: patterns first ----

    #[test]
    fn typing_inserts_at_the_caret_through_the_value_pattern_and_reads_it_back() {
        let p = platform();
        focus(&p, BODY);
        p.uia.items.lock().unwrap()[BODY].selection = Some((1, 0));
        *p.uia.foreground.lock().unwrap() = None; // no foreground needed for a pattern
        let o = typed(&p, "XY").unwrap();
        assert!(o.verified && o.delivery.as_deref() == Some("ax"), "{o:?}");
        assert_eq!(value(&p, BODY).as_deref(), Some("hXYéllo"), "at the caret, in UTF-16 units");
        assert_eq!((o.before.as_deref(), o.after.as_deref()), (Some("héllo"), Some("hXYéllo")));
        assert_eq!(sent(&p), 0, "no key was sent");
    }

    #[test]
    fn typing_replaces_a_selection() {
        let p = platform();
        focus(&p, BODY);
        p.uia.items.lock().unwrap()[BODY].selection = Some((1, 3));
        typed(&p, "ipp").unwrap();
        assert_eq!(value(&p, BODY).as_deref(), Some("hippo"));
    }

    #[test]
    fn an_empty_control_has_its_caret_at_the_start() {
        let p = platform();
        focus(&p, NAME);
        let o = typed(&p, "Ada").unwrap();
        assert!(o.verified, "{o:?}");
        assert_eq!(value(&p, NAME).as_deref(), Some("Ada"));
    }

    #[test]
    fn a_caret_that_cannot_be_read_is_never_guessed() {
        // PLAIN has text and no selection info: the pattern would have to guess where the caret is, so the
        // events go instead (which type wherever the caret really is), and they need the front
        let p = platform();
        focus(&p, PLAIN);
        *p.uia.foreground.lock().unwrap() = Some("Other".into());
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::ForegroundRequired);
        assert_eq!(value(&p, PLAIN).as_deref(), Some("text"), "nothing was rewritten");
        assert_eq!(sent(&p), 0);
    }

    #[test]
    fn a_plain_edit_with_text_and_no_caret_information_is_not_appended_to_by_guessing() {
        let p = platform();
        p.uia.items.lock().unwrap()[PLAIN].control = EDIT; // a plain edit control, but with no TextPattern to say where the caret is
        focus(&p, PLAIN);
        *p.uia.foreground.lock().unwrap() = Some("Other".into());
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::ForegroundRequired);
        assert_eq!(value(&p, PLAIN).as_deref(), Some("text"), "not rewritten with the text added at the end");
    }

    #[test]
    fn a_rich_document_is_not_rewritten_through_its_value() {
        let p = platform();
        focus(&p, RICH);
        *p.uia.foreground.lock().unwrap() = Some("Other".into());
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::ForegroundRequired);
        assert_eq!(value(&p, RICH).as_deref(), Some("rich"));
    }

    #[test]
    fn text_with_a_line_break_goes_as_key_events_even_where_a_pattern_could_take_it() {
        let mut m = mock();
        m.echo_keys = true;
        let p = UiaPlatform::new(m);
        focus(&p, BODY);
        let o = typed(&p, "a\nb").unwrap();
        assert_eq!(o.delivery.as_deref(), Some("event"));
        assert_eq!(value(&p, BODY).as_deref(), Some("hélloa\nb"), "the Return key, not a stray LF in a value");
        assert!(o.verified, "{o:?}");
        assert_eq!(p.uia.sent.lock().unwrap().iter().flatten().filter(|e| e.code == KeyCode::Vk(0x0D) && !e.up).count(), 1);
    }

    #[test]
    fn a_value_write_that_lands_wrong_is_a_verify_failure_and_one_that_is_ignored_falls_back_to_keys() {
        let mut m = mock();
        m.corrupt_sets = true;
        let p = UiaPlatform::new(m);
        focus(&p, NAME);
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::VerifyFailed);
        assert_eq!(sent(&p), 0);
        let mut m = mock();
        m.swallow_sets = true;
        m.echo_keys = true;
        let p = UiaPlatform::new(m);
        focus(&p, NAME);
        let o = typed(&p, "x").unwrap();
        assert_eq!(o.delivery.as_deref(), Some("event"), "the ignored write fell back to key events");
        assert_eq!(value(&p, NAME).as_deref(), Some("x"));
    }

    // ---- R5.2: a background action must not take the front ----
    //
    // UI Automation's proxy for a classic Win32 control (a plain edit, a WinForms text box or button) brings the control's window
    // forward when a pattern writes or invokes it (seen live: a raw UI Automation client does the same, with no deskhand code
    // in the call). The mock models that with `proxy_activates`; a quiet path (a window message) is what keeps the front.

    const NATIVE_EDIT: usize = 1;
    const NATIVE_BUTTON: usize = 2;
    const PLAIN_EDIT: usize = 3;
    const NATIVE_PASSWORD: usize = 4;

    /// The app is behind `Other`, and the proxy would bring it forward if a pattern were called on a classic control.
    fn background_mock() -> Mock { background_mock_with(vec![]) }
    /// The same with more controls, at items 5 and up (children of the window after the first four).
    fn background_mock_with(extra: Vec<Item>) -> Mock {
        let mut items = vec![
            item("Doc", WINDOW),
            Item { native: true, selection: Some((0, 0)), ..edit("Name", "ab") },
            Item { native: true, can_invoke: true, focusable: true, ..item("Save", BUTTON) },
            edit("Plain", "xy"),
            Item { native: true, password: true, ..edit("Password", "not-a-secret") },
        ];
        items.extend(extra);
        let other = items.len();
        items[0].children = (1..other).collect();
        items.push(item("OtherWin", WINDOW));
        let mut m = Mock::new(items, vec![(APP.into(), vec![0]), ("Other".into(), vec![other])]);
        *m.foreground.lock().unwrap() = Some("Other".into());
        m.proxy_activates = Some(APP.into());
        m
    }
    fn front(p: &UiaPlatform<Mock>) -> Option<String> { p.uia.foreground.lock().unwrap().clone() }
    fn quiet(p: &UiaPlatform<Mock>) -> Vec<&'static str> { p.uia.quiet_calls.lock().unwrap().clone() }
    fn append(p: &UiaPlatform<Mock>, i: usize, t: &str) -> Result<Outcome, ErrorCode> { p.act(APP, &Action::AppendText(deskhand_core::ElementId(id(i)), t.into())) }
    fn set(p: &UiaPlatform<Mock>, i: usize, t: &str) -> Result<Outcome, ErrorCode> { p.act(APP, &Action::SetValue(deskhand_core::ElementId(id(i)), t.into())) }
    fn click(p: &UiaPlatform<Mock>, i: usize) -> Result<Outcome, ErrorCode> { p.act(APP, &Action::Click(deskhand_core::ElementId(id(i)))) }

    #[test]
    fn an_append_to_a_classic_edit_in_the_background_goes_by_message_and_leaves_the_front() {
        let p = UiaPlatform::new(background_mock());
        let o = append(&p, NATIVE_EDIT, "cd").unwrap();
        assert!(o.verified, "{o:?}");
        assert_eq!(value(&p, NATIVE_EDIT).as_deref(), Some("abcd"));
        assert_eq!(o.delivery.as_deref(), Some("message"));
        assert_eq!(front(&p).as_deref(), Some("Other"), "the proxy was never asked, so the app did not come forward");
        assert_eq!(quiet(&p), vec!["replace_text"]);
    }

    #[test]
    fn a_set_value_on_a_classic_edit_in_the_background_goes_by_message_and_leaves_the_front() {
        let p = UiaPlatform::new(background_mock());
        let o = set(&p, NATIVE_EDIT, "new").unwrap();
        assert!(o.verified, "{o:?}");
        assert_eq!(value(&p, NATIVE_EDIT).as_deref(), Some("new"));
        assert_eq!(front(&p).as_deref(), Some("Other"));
    }

    #[test]
    fn typing_at_the_caret_into_a_classic_edit_in_the_background_goes_by_message_and_leaves_the_front() {
        let p = UiaPlatform::new(background_mock());
        focus(&p, NATIVE_EDIT);
        let o = typed(&p, "Z").unwrap();
        assert!(o.verified, "{o:?}");
        assert_eq!(value(&p, NATIVE_EDIT).as_deref(), Some("Zab"), "the caret is at the start");
        assert_eq!(o.delivery.as_deref(), Some("message"));
        assert_eq!(front(&p).as_deref(), Some("Other"));
        assert_eq!(sent(&p), 0, "no key went anywhere");
    }

    #[test]
    fn a_press_on_a_classic_button_in_the_background_goes_by_message_and_leaves_the_front() {
        let p = UiaPlatform::new(background_mock());
        let o = click(&p, NATIVE_BUTTON).unwrap();
        assert_eq!(o.delivery.as_deref(), Some("message"));
        assert_eq!(front(&p).as_deref(), Some("Other"));
        assert_eq!(quiet(&p), vec!["click"]);
        assert!(p.uia.invokes.lock().unwrap().is_empty(), "Invoke was not called");
    }

    #[test]
    fn typing_twice_into_a_classic_edit_in_the_background_keeps_the_caret_after_the_text() {
        let p = UiaPlatform::new(background_mock());
        focus(&p, NATIVE_EDIT);
        typed(&p, "a").unwrap();
        typed(&p, "b").unwrap();
        assert_eq!(value(&p, NATIVE_EDIT).as_deref(), Some("abab"), "the caret starts at 0 here: 'a' then 'b' goes after it, not before");
    }

    #[test]
    fn typing_in_the_middle_of_a_classic_edit_in_the_background_inserts_at_the_caret() {
        let m = background_mock();
        m.items.lock().unwrap()[NATIVE_EDIT] = Item { native: true, selection: Some((1, 1)), ..edit("Name", "abc") };
        let p = UiaPlatform::new(m);
        focus(&p, NATIVE_EDIT);
        typed(&p, "XY").unwrap();
        assert_eq!(value(&p, NATIVE_EDIT).as_deref(), Some("aXYc"), "the selected `b` is replaced");
        typed(&p, "Z").unwrap();
        assert_eq!(value(&p, NATIVE_EDIT).as_deref(), Some("aXYZc"), "and the caret is after what was typed");
    }

    #[test]
    fn a_write_longer_than_the_edit_limit_goes_through_the_pattern_and_the_old_text_stays_whole() {
        let m = background_mock_with(vec![Item { native: true, limit: Some(10), ..edit("Short", "abcd") }]); // 5
        let p = UiaPlatform::new(m);
        let o = append(&p, 5, "0123456789ABCDEFGHIJ").unwrap();
        assert_eq!(o.delivery.as_deref(), Some("ax"), "{o:?}");
        assert_eq!(value(&p, 5).as_deref(), Some("abcd0123456789ABCDEFGHIJ"));
        assert!(quiet(&p).is_empty(), "no message was sent: it would have cut the text");
        // one that fits still goes by message
        let o = set(&p, 5, "0123456789").unwrap();
        assert_eq!(o.delivery.as_deref(), Some("message"));
        assert_eq!(set(&p, 5, "0123456789A").unwrap().delivery.as_deref(), Some("ax"), "one over the limit does not");
    }

    #[test]
    fn a_message_write_that_lands_wrong_leaves_the_old_text_in_the_control() {
        let m = background_mock();
        m.quiet_empties_once.store(true, std::sync::atomic::Ordering::SeqCst); // the write emptied the control
        let p = UiaPlatform::new(m);
        assert_eq!(append(&p, NATIVE_EDIT, "cd").unwrap_err(), ErrorCode::VerifyFailed);
        assert_eq!(value(&p, NATIVE_EDIT).as_deref(), Some("ab"), "restored, not left empty");
        assert_eq!(quiet(&p), vec!["replace_text", "replace_text"], "the write, then the restore");
        let m = background_mock();
        m.quiet_empties_once.store(true, std::sync::atomic::Ordering::SeqCst);
        let p = UiaPlatform::new(m);
        assert_eq!(set(&p, NATIVE_EDIT, "new").unwrap_err(), ErrorCode::VerifyFailed);
        assert_eq!(value(&p, NATIVE_EDIT).as_deref(), Some("ab"));
    }

    #[test]
    fn a_message_write_that_emptied_the_control_is_undone_through_the_pattern_when_the_window_takes_no_more_messages() {
        let m = background_mock();
        m.quiet_empties_once.store(true, std::sync::atomic::Ordering::SeqCst);
        m.quiet_dies_after_empty.store(true, std::sync::atomic::Ordering::SeqCst);
        let p = UiaPlatform::new(m);
        assert_eq!(append(&p, NATIVE_EDIT, "cd").unwrap_err(), ErrorCode::VerifyFailed);
        assert_eq!(value(&p, NATIVE_EDIT).as_deref(), Some("ab"));
        assert_eq!(quiet(&p), vec!["replace_text"]);
    }

    #[test]
    fn a_control_without_a_quiet_path_is_still_written_through_its_pattern() {
        let p = UiaPlatform::new(background_mock());
        let o = append(&p, PLAIN_EDIT, "z").unwrap();
        assert_eq!(value(&p, PLAIN_EDIT).as_deref(), Some("xyz"));
        assert_eq!(o.delivery.as_deref(), Some("ax"));
        assert!(quiet(&p).is_empty());
    }

    #[test]
    fn a_window_that_did_not_take_the_message_is_written_through_the_pattern_and_the_result_is_still_true() {
        let mut m = background_mock();
        m.refuse_quiet = true;
        let p = UiaPlatform::new(m);
        let o = append(&p, NATIVE_EDIT, "cd").unwrap();
        assert!(o.verified && o.delivery.as_deref() == Some("ax"), "{o:?}");
        assert_eq!(value(&p, NATIVE_EDIT).as_deref(), Some("abcd"));
        let o = click(&p, NATIVE_BUTTON).unwrap();
        assert_eq!(o.delivery.as_deref(), Some("ax"));
        assert_eq!(p.uia.invokes.lock().unwrap().values().sum::<u32>(), 1, "Invoke ran once");
    }

    #[test]
    fn a_message_write_is_read_back_like_any_other() {
        let mut m = background_mock();
        m.corrupt_sets = true;
        let p = UiaPlatform::new(m);
        assert_eq!(append(&p, NATIVE_EDIT, "cd").unwrap_err(), ErrorCode::VerifyFailed);
        let mut m = background_mock();
        m.swallow_sets = true;
        let p = UiaPlatform::new(m);
        assert_eq!(set(&p, NATIVE_EDIT, "new").unwrap_err(), ErrorCode::VerifyFailed, "a message the control ignored is not claimed");
    }

    /// The quiet path's own safety checks, asked of the transport directly (the model refuses some of these earlier, so a test through
    /// `append` would not reach them), and the same cases through `append`/`set` to see that a refusal falls back to a pattern that
    /// refuses too and nothing is written.
    #[test]
    fn the_message_path_refuses_a_password_a_read_only_a_disabled_and_a_blocked_edit_and_text_with_a_nul() {
        let m = background_mock_with(vec![
            Item { native: true, read_only: true, ..edit("ReadOnly", "ro") },                  // 5
            Item { native: true, disabled: true, ..edit("Disabled", "off") },                  // 6
            Item { native: true, blocked: true, ..edit("InDisabledPanel", "blk") },            // 7
        ]);
        let p = UiaPlatform::new(m);
        let el = |i: usize| id(i);
        let quiet_write = |i: usize, text: &str| { use crate::model::Uia; p.uia.replace_text_quiet(&p.resolve(APP, &el(i)).unwrap(), 0, None, text) };
        assert_eq!(quiet_write(NATIVE_EDIT, "ok"), Ok(()), "the control the checks let through");
        assert_eq!(quiet_write(NATIVE_PASSWORD, "x"), Err(ErrorCode::Unsupported), "a password");
        assert_eq!(quiet_write(5, "x"), Err(ErrorCode::Unsupported), "read-only");
        assert_eq!(quiet_write(6, "x"), Err(ErrorCode::Unsupported), "disabled");
        assert_eq!(quiet_write(7, "x"), Err(ErrorCode::Unsupported), "in a disabled window or panel");
        assert_eq!(quiet_write(NATIVE_EDIT, "a\0b"), Err(ErrorCode::Unsupported), "a NUL");
        assert_eq!(value(&p, NATIVE_EDIT).as_deref(), Some("ok"));
        assert_eq!(value(&p, 5).as_deref(), Some("ro"));
        // through the actions: the pattern refuses the same controls, and nothing is written by either path
        for i in [5, 6, 7] {
            assert_eq!(append(&p, i, "z").unwrap_err(), ErrorCode::Unavailable, "item {i}");
            assert_eq!(set(&p, i, "z").unwrap_err(), ErrorCode::Unavailable, "item {i}");
        }
        assert_eq!((value(&p, 5).as_deref(), value(&p, 6).as_deref(), value(&p, 7).as_deref()), (Some("ro"), Some("off"), Some("blk")));
        assert_eq!(quiet(&p), vec!["replace_text"], "only the one allowed write above went by message");
        // a password is refused by the model before any write is tried
        assert_eq!(append(&p, NATIVE_PASSWORD, "x").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(set(&p, NATIVE_PASSWORD, "x").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(value(&p, NATIVE_PASSWORD).as_deref(), Some("not-a-secret"));
    }

    #[test]
    fn a_press_on_a_disabled_button_or_one_in_a_disabled_window_is_not_posted() {
        let m = background_mock_with(vec![
            Item { native: true, can_invoke: true, disabled: true, ..item("Off", BUTTON) },     // 5
            Item { native: true, can_invoke: true, blocked: true, ..item("Blocked", BUTTON) },  // 6
        ]);
        let p = UiaPlatform::new(m);
        for i in [5, 6] {
            let o = click(&p, i).unwrap();
            assert_eq!(o.delivery.as_deref(), Some("ax"), "item {i} went through the pattern, not by message");
        }
        assert!(quiet(&p).is_empty());
    }

    #[test]
    fn a_focus_in_a_background_app_is_refused_and_nothing_is_focused() {
        let p = UiaPlatform::new(background_mock());
        let o = p.act(APP, &Action::Perform(deskhand_core::ElementId(id(NATIVE_EDIT)), Verb::Focus));
        assert_eq!(o.unwrap_err(), ErrorCode::ForegroundRequired, "SetFocus would bring the window forward; the engine's rule decides whether it may");
        assert_eq!(front(&p).as_deref(), Some("Other"));
        assert_eq!(*p.uia.focus.lock().unwrap(), None);
        // in front it is the same call as before
        *p.uia.foreground.lock().unwrap() = Some(APP.into());
        assert!(p.act(APP, &Action::Perform(deskhand_core::ElementId(id(NATIVE_EDIT)), Verb::Focus)).unwrap().verified);
    }

    #[test]
    fn a_focus_in_a_background_app_needs_the_front_because_set_focus_brings_it_forward() {
        let p = UiaPlatform::new(background_mock());
        let focus_it = Action::Perform(deskhand_core::ElementId(id(NATIVE_EDIT)), Verb::Focus);
        assert_eq!(p.foreground(APP, &focus_it), Foreground::NotInFront);
        *p.uia.foreground.lock().unwrap() = Some(APP.into());
        assert_eq!(p.foreground(APP, &focus_it), Foreground::InFront);
        // the rest of the verbs are pattern calls that move nothing
        let inc = Action::Perform(deskhand_core::ElementId(id(NATIVE_EDIT)), Verb::Increment);
        assert_eq!(p.foreground(APP, &inc), Foreground::NotNeeded);
    }

    // ---- type_text: key events ----

    fn keys_platform(echo: bool) -> UiaPlatform<Mock> {
        let mut m = mock();
        m.echo_keys = echo;
        let p = UiaPlatform::new(m);
        p.uia.items.lock().unwrap()[PLAIN].selection = None;
        focus(&p, PLAIN);
        p
    }

    #[test]
    fn key_events_type_unicode_and_are_read_back() {
        let p = keys_platform(true);
        let o = typed(&p, "é\u{1F600}!").unwrap();
        assert!(o.verified && o.delivery.as_deref() == Some("event"), "{o:?}");
        assert_eq!(value(&p, PLAIN).as_deref(), Some("texté\u{1F600}!"));
        // no event is a bare Return or other key: only Unicode units
        assert!(p.uia.sent.lock().unwrap().iter().flatten().all(|e| matches!(e.code, KeyCode::Unit(_))));
    }

    #[test]
    fn key_events_that_the_app_ignored_are_not_claimed() {
        let p = keys_platform(false);
        let o = typed(&p, "x").unwrap();
        assert!(!o.verified && o.summary.contains("does not show them"), "{o:?}");
    }

    #[test]
    fn key_events_only_go_to_the_foreground_app_and_nothing_is_sent_otherwise() {
        for front in [Some("Other"), None] {
            let p = keys_platform(true);
            *p.uia.foreground.lock().unwrap() = front.map(String::from);
            assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::ForegroundRequired, "{front:?}");
            assert_eq!(sent(&p), 0, "{front:?}");
        }
    }

    #[test]
    fn a_long_text_goes_in_batches_with_the_person_looked_for_before_each() {
        let p = keys_platform(true);
        let text = "abcdefghij".repeat(5); // 50 characters, 100 events: four batches of at most 32
        let looks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let l = std::sync::Arc::clone(&looks);
        *p.uia.on_idle.lock().unwrap() = Some(Box::new(move |_| { l.fetch_add(1, std::sync::atomic::Ordering::SeqCst); }));
        typed(&p, &text).unwrap();
        let batches = p.uia.sent.lock().unwrap().len();
        assert!(batches >= 4, "{batches}");
        assert!(p.uia.sent.lock().unwrap().iter().all(|b| b.len() <= crate::input::BATCH_EVENTS));
        assert!(looks.load(std::sync::atomic::Ordering::SeqCst) > batches, "idle was read before every batch (and before the first look at the control)");
        assert_eq!(value(&p, PLAIN).as_deref(), Some(format!("text{text}").as_str()));
    }

    #[test]
    fn a_tab_or_return_ends_a_batch_so_focus_that_moves_into_a_password_stops_the_rest_of_the_text() {
        for sep in ["\t", "\n"] {
            let mut m = mock();
            m.echo_keys = true;
            m.focus_after_key = Some((if sep == "\t" { 0x09 } else { 0x0D }, PASSWORD));
            let p = UiaPlatform::new(m);
            p.uia.items.lock().unwrap()[PLAIN].selection = None;
            focus(&p, PLAIN);
            // the key after "a" moves the focus to the password; what follows it is what must never be typed there
            assert_eq!(typed(&p, &format!("a{sep}typed-after-tab")).unwrap_err(), ErrorCode::Unsupported, "{sep:?}");
            let sent_text: String = p.uia.sent.lock().unwrap().iter().flatten().filter(|e| !e.up).filter_map(|e| if let KeyCode::Unit(u) = e.code { char::from_u32(u32::from(u)) } else { None }).collect();
            assert_eq!(sent_text, "a", "only what came before the focus-moving key was sent ({sep:?})");
            assert_eq!(value(&p, PASSWORD).as_deref(), Some("not-a-secret"));
        }
    }

    #[test]
    fn the_person_starting_to_type_mid_text_stops_it_with_nothing_more_sent() {
        let p = keys_platform(true);
        // idle for the first two looks (the wait before the target is read and the first batch's), then busy for good
        *p.uia.idle_script.lock().unwrap() = [Some(9.0), Some(9.0)].into_iter().chain(std::iter::repeat_n(Some(0.0), 200)).collect();
        let err = typed(&p, &"abcdefghij".repeat(5)).unwrap_err();
        assert_eq!(err, ErrorCode::UserActive);
        let n = p.uia.sent.lock().unwrap().len();
        assert_eq!(n, 1, "the first batch went, the second was held back and given up on");
        assert!(*p.uia.slept.lock().unwrap() >= Duration::from_millis(5000), "it waited the whole five seconds first");
    }

    // ---- type_text: what is refused ----

    #[test]
    fn a_password_is_never_typed_into_by_pattern_or_by_key() {
        let mut m = mock();
        m.echo_keys = true;
        let p = UiaPlatform::new(m);
        focus(&p, PASSWORD);
        assert_eq!(typed(&p, "not-a-secret-typed").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(sent(&p), 0);
        assert_eq!(value(&p, PASSWORD).as_deref(), Some("not-a-secret"));
    }

    #[test]
    fn focus_that_moves_into_a_password_while_waiting_stops_the_typing() {
        let p = keys_platform(true);
        // the person is busy for a moment; in that moment the focus lands on the password field
        *p.uia.idle_script.lock().unwrap() = [Some(0.0), Some(0.0)].into_iter().collect();
        *p.uia.on_idle.lock().unwrap() = Some(Box::new(|m| *m.focus.lock().unwrap() = Some(PASSWORD)));
        assert_eq!(typed(&p, "not-a-secret-typed").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(sent(&p), 0);
    }

    #[test]
    fn the_app_going_to_the_background_during_the_wait_stops_the_typing() {
        let p = keys_platform(true);
        *p.uia.idle_script.lock().unwrap() = [Some(0.0)].into_iter().collect();
        *p.uia.on_idle.lock().unwrap() = Some(Box::new(|m| *m.foreground.lock().unwrap() = Some("Other".into())));
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::ForegroundRequired);
        assert_eq!(sent(&p), 0, "what was read before the wait is not trusted after it");
    }

    #[test]
    fn typing_needs_text_a_focus_and_an_app() {
        let p = platform();
        assert_eq!(typed(&p, "").unwrap_err(), ErrorCode::InvalidInput);
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::NotFound, "nothing has the focus");
        focus(&p, NAME);
        for bad in ["a\u{1b}b", "\u{7}", "x\0"] { assert_eq!(typed(&p, bad).unwrap_err(), ErrorCode::InvalidInput, "{bad:?}"); }
        assert_eq!(value(&p, NAME).as_deref(), Some(""), "a refused text changes nothing");
        assert_eq!(p.act("Nope", &Action::TypeText("x".into())).unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn typing_waits_for_a_busy_person_before_touching_anything_and_gives_up_after_five_seconds() {
        let p = platform();
        focus(&p, NAME);
        *p.uia.idle.lock().unwrap() = Some(0.0);
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::UserActive);
        assert_eq!(value(&p, NAME).as_deref(), Some(""), "even the pattern write waits for the person");
        assert!(*p.uia.slept.lock().unwrap() >= Duration::from_millis(5000));
        // 0.2 s idle is still too soon; 0.4 s is enough
        *p.uia.idle.lock().unwrap() = Some(0.2);
        assert_eq!(typed(&p, "x").unwrap_err(), ErrorCode::UserActive);
        *p.uia.idle.lock().unwrap() = Some(0.4);
        assert!(typed(&p, "x").is_ok());
    }

    // ---- key ----

    #[test]
    fn a_key_goes_to_the_app_in_front() {
        let p = platform();
        focus(&p, NAME);
        let o = key(&p, "Return").unwrap();
        assert!(!o.verified && o.delivery.as_deref() == Some("event"), "a key is never claimed verified: {o:?}");
        let sent = p.uia.sent.lock().unwrap().clone();
        assert_eq!(sent, vec![vec![KeyEvent { code: KeyCode::Vk(0x0D), up: false, extended: false }, KeyEvent { code: KeyCode::Vk(0x0D), up: true, extended: false }]]);
        key(&p, "ctrl+a").unwrap();
        assert_eq!(p.uia.sent.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_key_for_an_app_that_is_not_in_front_is_refused_and_nothing_is_sent() {
        for front in [Some("Other"), None] {
            let p = platform();
            *p.uia.foreground.lock().unwrap() = front.map(String::from);
            for k in ["Return", "ctrl+a", "Left", "a", "F5"] {
                assert_eq!(key(&p, k).unwrap_err(), ErrorCode::ForegroundRequired, "{k} with {front:?} in front");
            }
            assert_eq!(sent(&p), 0);
            assert_eq!(*p.uia.slept.lock().unwrap(), Duration::ZERO, "refused at once, without making the person wait");
        }
    }

    #[test]
    fn a_background_app_is_refused_even_when_the_person_is_busy_and_without_waiting_for_them() {
        let p = platform();
        *p.uia.foreground.lock().unwrap() = Some("Other".into());
        *p.uia.idle.lock().unwrap() = Some(0.0);
        assert_eq!(key(&p, "Return").unwrap_err(), ErrorCode::ForegroundRequired, "not user_active: the refusal does not depend on the person");
        assert_eq!(*p.uia.slept.lock().unwrap(), Duration::ZERO);
    }

    #[test]
    fn the_windows_key_and_window_switchers_are_refused() {
        let p = platform();
        for k in ["cmd+a", "super+r", "alt+Tab", "ctrl+Escape"] {
            assert_eq!(key(&p, k).unwrap_err(), ErrorCode::Unsupported, "{k}");
        }
        assert_eq!(sent(&p), 0);
    }

    #[test]
    fn a_key_needs_a_real_chord_and_a_real_app() {
        let p = platform();
        for k in ["", "not+a+key", "hyper+x", "ab", "cmd+"] { assert_eq!(key(&p, k).unwrap_err(), ErrorCode::InvalidInput, "{k:?}"); }
        assert_eq!(p.act("Nope", &Action::Key("Return".into())).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(sent(&p), 0);
    }

    #[test]
    fn with_a_password_in_the_focus_only_moving_and_submitting_keys_go_out() {
        let p = platform();
        focus(&p, PASSWORD);
        for k in ["a", "shift+a", "space", "5", "ctrl+v", "ctrl+x", "ctrl+z", "ctrl+y", "ctrl+a", "Backspace", "Delete", "ctrl+Backspace", "F2"] {
            assert_eq!(key(&p, k).unwrap_err(), ErrorCode::Unsupported, "{k}");
        }
        assert_eq!(sent(&p), 0);
        for k in ["Return", "Tab", "shift+Tab", "Escape", "Left", "Right", "Up", "Down", "Home", "End", "ctrl+Left"] { key(&p, k).unwrap(); }
        assert_eq!(p.uia.sent.lock().unwrap().len(), 11);
        // away from the password the same chords are ordinary keys
        focus(&p, NAME);
        key(&p, "ctrl+v").unwrap();
        key(&p, "Backspace").unwrap();
        // and a character with nothing focused at all has nowhere to go
        *p.uia.focus.lock().unwrap() = None;
        assert_eq!(key(&p, "a").unwrap_err(), ErrorCode::NotFound);
        key(&p, "Escape").unwrap();
    }

    #[test]
    fn an_editing_chord_is_refused_when_the_focus_moves_into_a_password_during_the_wait() {
        let p = platform();
        focus(&p, NAME);
        *p.uia.idle_script.lock().unwrap() = [Some(0.0)].into_iter().collect();
        *p.uia.on_idle.lock().unwrap() = Some(Box::new(|m| *m.focus.lock().unwrap() = Some(PASSWORD)));
        assert_eq!(key(&p, "ctrl+v").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(sent(&p), 0);
    }

    #[test]
    fn a_key_waits_for_a_busy_person_and_then_sends_nothing() {
        let p = platform();
        *p.uia.idle.lock().unwrap() = Some(0.1);
        assert_eq!(key(&p, "Return").unwrap_err(), ErrorCode::UserActive);
        assert_eq!(sent(&p), 0);
        assert!(*p.uia.slept.lock().unwrap() >= Duration::from_millis(5000));
        // the person stops after a second: the key goes
        let p = platform();
        *p.uia.idle_script.lock().unwrap() = std::iter::repeat_n(Some(0.0), 20).collect();
        key(&p, "Return").unwrap();
        assert_eq!(sent(&p), 2);
    }

    #[test]
    fn a_key_is_not_sent_if_the_app_left_the_front_while_the_person_was_waited_for() {
        let p = platform();
        *p.uia.idle_script.lock().unwrap() = [Some(0.0)].into_iter().collect();
        *p.uia.on_idle.lock().unwrap() = Some(Box::new(|m| *m.foreground.lock().unwrap() = Some("Other".into())));
        assert_eq!(key(&p, "Return").unwrap_err(), ErrorCode::ForegroundRequired);
        assert_eq!(sent(&p), 0);
    }

    #[test]
    fn a_key_that_could_not_be_sent_lets_go_of_its_modifiers() {
        let mut m = mock();
        m.refuse_keys = true;
        let p = UiaPlatform::new(m);
        assert_eq!(key(&p, "ctrl+shift+a").unwrap_err(), ErrorCode::Unavailable);
        // the refused chord is not recorded; the release is also refused here, but it was attempted: prove it with a transport that fails once
        struct Once(std::sync::Mutex<Vec<Vec<KeyEvent>>>, std::sync::atomic::AtomicBool);
        impl Uia for Once {
            fn windows(&self, _: &str) -> Result<Vec<String>, ErrorCode> { Ok(vec!["0".into()]) }
            fn app_names(&self) -> Result<Vec<String>, ErrorCode> { Ok(vec![]) }
            fn name(&self, _: &String) -> Option<String> { None }
            fn control_type(&self, _: &String) -> u32 { 0 }
            fn is_offscreen(&self, _: &String) -> Option<bool> { None }
            fn is_password(&self, _: &String) -> bool { false }
            fn is_multiline(&self, _: &String) -> bool { false }
            fn children(&self, _: &String) -> Result<Vec<String>, ErrorCode> { Ok(vec![]) }
            fn value(&self, _: &String) -> Option<String> { None }
            fn can_value(&self, _: &String) -> bool { false }
            fn set_value(&self, _: &String, _: &str) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
            fn can_invoke(&self, _: &String) -> bool { false }
            fn invoke(&self, _: &String) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
            fn foreground(&self) -> Option<String> { Some("App".into()) }
            fn diagnostics(&self) -> Vec<deskhand_core::Check> { vec![] }
            fn send_keys(&self, e: &[KeyEvent]) -> Result<(), ErrorCode> {
                self.0.lock().unwrap().push(e.to_vec());
                if self.1.swap(false, std::sync::atomic::Ordering::SeqCst) { Err(ErrorCode::Unavailable) } else { Ok(()) }
            }
            fn sleep(&self, _: Duration) {}
        }
        let p = UiaPlatform::new(Once(Default::default(), std::sync::atomic::AtomicBool::new(true)));
        assert_eq!(p.act("App", &Action::Key("ctrl+shift+a".into())).unwrap_err(), ErrorCode::Unavailable);
        let calls = p.uia.0.lock().unwrap().clone();
        assert_eq!(calls.len(), 2, "the chord, then the release");
        assert!(calls[1].iter().all(|e| e.up) && calls[1].len() == 2, "shift and ctrl released: {:?}", calls[1]);
    }

    #[test]
    fn a_key_says_when_the_focused_value_changed() {
        let mut m = mock();
        m.echo_keys = true;
        let p = UiaPlatform::new(m);
        focus(&p, BODY);
        let o = key(&p, "Return").unwrap();
        assert!(!o.verified && o.summary.contains("value changed"), "{o:?}");
        assert_eq!((o.before.as_deref(), o.after.as_deref()), (Some("héllo"), Some("héllo\n")));
    }

    #[test]
    fn a_plan_knows_which_keys_need_the_front() {
        let p = platform();
        let fg = |k: &str| p.foreground(APP, &Action::Key(k.into()));
        assert_eq!(fg("Return"), Foreground::InFront);
        assert_eq!(fg("ctrl+a"), Foreground::InFront);
        *p.uia.foreground.lock().unwrap() = Some("Other".into());
        assert_eq!(fg("Return"), Foreground::NotInFront);
        *p.uia.foreground.lock().unwrap() = None;
        assert_eq!(fg("Return"), Foreground::Unknown);
        assert_eq!(fg("cmd+a"), Foreground::NotNeeded, "refused anyway");
        assert_eq!(fg("nonsense+"), Foreground::NotNeeded);
        assert_eq!(p.foreground(APP, &Action::TypeText("x".into())), Foreground::NotNeeded);
    }

    // ---- activate and launch ----

    #[test]
    fn activate_brings_the_app_forward_and_reads_the_foreground_to_check() {
        let p = platform();
        *p.uia.foreground.lock().unwrap() = Some("Other".into());
        let o = p.act(APP, &Action::Activate).unwrap();
        assert!(o.verified, "{o:?}");
        assert_eq!(p.frontmost().as_deref(), Some(APP));
        assert_eq!(*p.uia.activated.lock().unwrap(), vec![WIN]);
        assert_eq!(p.act("Nope", &Action::Activate).unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn activate_that_windows_refused_is_a_verify_failure_not_a_success() {
        let mut m = mock();
        m.refuse_activate = true;
        *m.foreground.lock().unwrap() = Some("Other".into());
        let p = UiaPlatform::new(m);
        assert_eq!(p.act(APP, &Action::Activate).unwrap_err(), ErrorCode::VerifyFailed);
        assert_eq!(p.frontmost().as_deref(), Some("Other"));
    }

    #[test]
    fn activate_does_not_take_the_front_from_a_person_who_is_typing() {
        let p = platform();
        *p.uia.foreground.lock().unwrap() = Some("Other".into());
        *p.uia.idle.lock().unwrap() = Some(0.0);
        assert_eq!(p.act(APP, &Action::Activate).unwrap_err(), ErrorCode::UserActive);
        assert!(p.uia.activated.lock().unwrap().is_empty());
    }

    #[test]
    fn launch_starts_a_program_once_and_names_what_to_call_it() {
        let p = platform();
        let o = p.act("calc", &Action::Launch { activate: false }).unwrap();
        assert!(o.verified && o.summary.contains("started (pid 4242)") && o.summary.contains("`calc`"), "{o:?}");
        assert_eq!(*p.uia.spawned.lock().unwrap(), vec!["calc".to_string()]);
        assert_eq!(p.frontmost().as_deref(), Some(APP), "a quiet start leaves the front alone");
        let o = p.act("calc", &Action::Launch { activate: false }).unwrap();
        assert!(o.summary.contains("already running"), "{o:?}");
        assert_eq!(p.uia.spawned.lock().unwrap().len(), 1, "no second instance");
        // an app that is already open is not started again either
        p.act(APP, &Action::Launch { activate: false }).unwrap();
        assert_eq!(p.uia.spawned.lock().unwrap().len(), 1);
    }

    #[test]
    fn launch_by_exe_name_runs_the_same_program_and_reports_the_app_name() {
        let p = platform();
        let o = p.act("calc.exe", &Action::Launch { activate: false }).unwrap();
        assert!(o.verified && o.summary.contains("`calc`"), "{o:?}");
        assert_eq!(*p.uia.spawned.lock().unwrap(), vec!["calc.exe".to_string()]);
        assert_eq!(p.aliases("calc.exe"), vec!["calc".to_string()], "a deny written for `calc` stops `calc.exe`");
        assert!(p.aliases("calc").is_empty());
    }

    #[test]
    fn launch_refuses_anything_that_is_not_a_program_name_before_starting_anything() {
        let p = platform();
        for bad in ["", "-x", r"C:\Windows\System32\calc.exe", "..\\calc", "calc /c", "http://example.com", "notes.txt", "calc;calc", "a|b", "con"] {
            assert_eq!(p.act(bad, &Action::Launch { activate: false }).unwrap_err(), ErrorCode::InvalidInput, "{bad:?}");
        }
        assert!(p.uia.spawned.lock().unwrap().is_empty());
    }

    #[test]
    fn launch_of_a_program_that_does_not_exist_is_not_found() {
        let p = platform();
        assert_eq!(p.act("nosuchprogram", &Action::Launch { activate: false }).unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn launch_that_shows_no_window_says_so_instead_of_claiming_success() {
        let mut m = mock();
        m.windowless = vec!["ghost".into()];
        let p = UiaPlatform::new(m);
        let o = p.act("ghost", &Action::Launch { activate: false }).unwrap();
        assert!(!o.verified && o.summary.contains("no window"), "{o:?}");
        assert!(*p.uia.slept.lock().unwrap() >= Duration::from_secs(10), "it gave the app ten seconds");
    }

    #[test]
    fn launch_with_activate_brings_it_forward_unless_the_person_is_typing() {
        let p = platform();
        let o = p.act("calc", &Action::Launch { activate: true }).unwrap();
        assert!(o.verified && o.summary.contains("in front"), "{o:?}");
        assert_eq!(p.frontmost().as_deref(), Some("calc"));
        let p = platform();
        *p.uia.idle.lock().unwrap() = Some(0.0);
        let o = p.act("calc", &Action::Launch { activate: true }).unwrap();
        assert!(!o.verified && o.summary.contains("NOT brought forward"), "{o:?}");
        assert_eq!(p.frontmost().as_deref(), Some(APP), "the person's front stays");
        assert_eq!(p.uia.spawned.lock().unwrap().len(), 1, "but the program was started");
    }
}
