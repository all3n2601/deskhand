//! Window-level leases and handoff (R7.6; the design is `docs/leases-windows.md`).
//!
//! A lease is on the whole app (`Hub::leases`, as ever) or on one window of it (`WindowLeases`, here). Everything that
//! can be decided without the hub is a pure function in this file (which window an element is in, which windows
//! a lease still means after the windows moved, which windows an action lands in); the `impl Hub` blocks at the
//! end hold the few places that need the clock, the audit log or the platform. A child of `hub`, so it reads the hub's
//! private fields, and `hub.rs` itself only carries the hooks that call in.
use super::*;
use crate::{Capability, CapResult, WindowInfo};
use serde::{Deserialize, Serialize};

/// The owner a person's take-back is recorded under. A session id is `<hex>-<n>`, so it can never equal this.
pub const PERSON: &str = "person";
/// How a refusal names the person as the holder, in its detail. A client may look for it to tell "the person took this back"
/// (do not retry, do not work around it) from another agent holding it (wait, or take something else).
pub const TAKEN_BACK: &str = "the person (taken back)";
/// How long a take-back holds when the person gives no time, and the longest it may hold.
pub const DEFAULT_HOLD_MS: u64 = 300_000;
pub const MAX_HOLD_MS: u64 = 3_600_000;

/// A window as a lease knows it: the id `list_windows` gave and the title it had then (the title is what the id is
/// checked against, because ids are positions).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeasedWindow {
    pub id: String,
    pub title: String,
}

/// What a granted lease covers, and for how long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Granted {
    pub ttl_ms: u64,
    /// `Some` for a window lease. The window as it was resolved now, which is not always the id that was asked for.
    pub window: Option<LeasedWindow>,
}

/// One lease as `lease.list` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseView {
    pub app: String,
    /// `app` or `window`.
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<LeasedWindow>,
    /// The session id, or `person` for a take-back.
    pub holder: String,
    /// The name the holder's client gave its session (client-chosen: data, never trusted); empty for the person.
    pub name: String,
    pub expires_in_ms: u64,
    /// A person's hold on a window whose title came to be shared by another window of the app: it now holds every window with that
    /// title (deskhand cannot tell which one the person took back, and never lets go of the person's hold on a guess).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub widened: bool,
}

pub(super) struct WindowLease {
    /// Given once, when the lease is granted (a renewal keeps it): a lease let go and taken again is another lease.
    serial: u64,
    owner: String,
    window: LeasedWindow,
    expires_ms: u64,
    ttl_ms: u64,
    /// A person's hold widened to every window with its title (see `reconcile`).
    widened: bool,
}

/// The window leases of every app. Empty for nearly everyone, which is what keeps the old per-app check as cheap as it was.
#[derive(Default)]
pub(super) struct WindowLeases {
    by_app: HashMap<String, Vec<WindowLease>>,
    /// The wording of the last refusal for the audit log (no window titles in it).
    audited: Option<String>,
    /// The detail of the last refusal whose holder is the person (a take-back), exactly as it was set. The daemon marks a refusal as the
    /// person's (`error.data.holder`) only when the detail it sends is this one: never by reading the words, which also carry a
    /// session's self-chosen name and window titles.
    person_detail: Option<String>,
    /// The last serial given to a lease.
    serials: u64,
    /// For each app, its leases as last seen by `generation` and the generation they were given.
    seen: HashMap<String, (Vec<LeaseKey>, u64)>,
    /// The last generation given.
    generations: u64,
}

/// What a lease check depends on, of one lease: which lease (its serial), whose, and which window.
type LeaseKey = (u64, String, String, String);

impl WindowLeases {
    pub(super) fn any(&self, app: &str) -> bool { self.by_app.get(app).is_some_and(|v| !v.is_empty()) }
    fn apps(&self) -> Vec<String> { self.by_app.iter().filter(|(_, v)| !v.is_empty()).map(|(a, _)| a.clone()).collect() }
    fn of(&self, app: &str) -> &[WindowLease] { self.by_app.get(app).map_or(&[], Vec::as_slice) }
    fn of_mut(&mut self, app: &str) -> &mut Vec<WindowLease> { self.by_app.entry(app.to_string()).or_default() }

    /// A serial for a lease being granted.
    fn next_serial(&mut self) -> u64 { self.serials += 1; self.serials }

    /// A number that changes whenever the app's window leases do (one granted, let go, taken again, moved to another id or
    /// title; not a renewal), and only then: compared exactly, never a hash. A window list made before the hub lock is used by a lease
    /// check only if this is what it was when the list was planned (a lease taken since, on a window that list may not show, must not
    /// be judged, or dropped as gone, by it).
    pub(super) fn generation(&mut self, app: &str) -> u64 {
        let mut now: Vec<LeaseKey> = self.of(app).iter().map(|l| (l.serial, l.owner.clone(), l.window.id.clone(), l.window.title.clone())).collect();
        now.sort_unstable();
        match self.seen.get(app) {
            Some((was, g)) if *was == now => *g,
            _ => {
                self.generations += 1;
                self.seen.insert(app.to_string(), (now, self.generations));
                self.generations
            }
        }
    }
    fn tidy(&mut self, app: &str) { if self.by_app.get(app).is_some_and(Vec::is_empty) { self.by_app.remove(app); } }
}

// ---- pure rules ----

/// Element ids are positions (`0.2.1.3`): digits and dots. Anything else (a browser's element id, a name) says nothing about a window.
fn is_position(id: &str) -> bool { !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit() || b == b'.') && !id.starts_with('.') && !id.ends_with('.') && !id.contains("..") }

/// Whether the element at `element` is the window at `window` or inside it. A `.` must follow the window's id, so
/// window `0.2` holds `0.2.1` and not `0.20`.
pub fn element_in_window(element: &str, window: &str) -> bool {
    element == window || element.strip_prefix(window).is_some_and(|rest| rest.starts_with('.'))
}

/// The window (by index into `windows`) an element is in: the deepest one, when windows are nested.
fn window_of(windows: &[WindowInfo], element: &str) -> Option<usize> {
    if !is_position(element) { return None; }
    windows.iter().enumerate().filter(|(_, w)| element_in_window(element, &w.id)).max_by_key(|(_, w)| w.id.len()).map(|(i, _)| i)
}

/// Where an action lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The app as a whole (a launch, a quit, a menu choice, an undo, ...), or somewhere no window claims.
    App,
    /// These windows, by id as the platform lists them now. An action that touches two (a drag) needs both.
    Windows(Vec<String>),
}

/// Which windows `action` lands in, given the windows as they are now.
pub fn target_of(action: &Action, windows: &[WindowInfo]) -> Target {
    let in_elements = |ids: &[&str]| -> Target {
        let mut hit = vec![];
        for id in ids {
            match window_of(windows, id) {
                Some(i) => { if !hit.contains(&windows[i].id) { hit.push(windows[i].id.clone()); } }
                None => return Target::App,
            }
        }
        if hit.is_empty() { Target::App } else { Target::Windows(hit) }
    };
    let focused = || match windows.iter().find(|w| w.focused) { Some(w) => Target::Windows(vec![w.id.clone()]), None => Target::App };
    match action {
        Action::Click(ElementId(id)) | Action::AppendText(ElementId(id), _) | Action::SetValue(ElementId(id), _) | Action::Perform(ElementId(id), _) => in_elements(&[id]),
        Action::Window { id, .. } => match windows.iter().find(|w| w.id == *id) { Some(w) => Target::Windows(vec![w.id.clone()]), None => Target::App },
        // keys and typed text go to whichever window has the keyboard
        Action::TypeText(_) | Action::TypeSecret { .. } | Action::Key(_) => focused(),
        Action::Pointer(p) => {
            let mut ids: Vec<&str> = vec![];
            let mut hit: Vec<String> = vec![];
            for s in p.spots() {
                match (s.element_id(), s) {
                    (Some(id), _) => ids.push(id),
                    (None, crate::Spot::Point { x, y }) => {
                        let at: Vec<&WindowInfo> = windows.iter().filter(|w| !w.minimized && w.bounds.is_some_and(|b| b.contains(*x, *y))).collect();
                        if at.is_empty() { return Target::App; }
                        for w in at { if !hit.contains(&w.id) { hit.push(w.id.clone()); } }
                    }
                    (None, _) => return Target::App,
                }
            }
            if !ids.is_empty() {
                match in_elements(&ids) {
                    Target::Windows(more) => { for id in more { if !hit.contains(&id) { hit.push(id); } } }
                    Target::App => return Target::App,
                }
            }
            if hit.is_empty() { Target::App } else { Target::Windows(hit) }
        }
        Action::Launch { .. } | Action::Activate | Action::Quit | Action::Menu { .. } | Action::Undo => Target::App,
    }
}

/// Why a window lease was let go, for the audit line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dropped {
    /// No window answers to the id and title any more.
    Gone,
    /// Two holders' leases now name one window (two windows with one title, one of them closed).
    Ambiguous,
}

/// What `reconcile` changed: the leases let go, with why, and the person's holds widened (the id the hold was under, and how many
/// windows it holds now).
#[derive(Default)]
pub(super) struct Reconciled {
    pub dropped: Vec<(WindowLease, Dropped)>,
    pub widened: Vec<(String, usize)>,
}

/// Re-point `leases` at the windows as they are now, and say which cannot be kept, with why.
/// Ids are positions: a lease follows its title (the rule `manage_window` uses), and a lease whose window is gone is dropped.
/// An agent's lease that can no longer be told from another window is dropped (fail closed for the agent): two windows with its title and
/// neither at its id (`Gone`), or the window at its id carrying the title while another does too (`Ambiguous`: a match by position
/// alone). So are agents' leases of different holders that now name one window.
/// The person's hold is never let go on a guess: when its title is now on two windows or more (whether or not the window at its id still
/// carries it), it is widened to every window with that title, and an agent's lease on any of them gives way to it.
pub(super) fn reconcile(leases: &mut Vec<WindowLease>, fresh: &[WindowInfo]) -> Reconciled {
    let mut resolved: Vec<(WindowLease, usize)> = vec![];
    let mut out = Reconciled::default();
    for mut l in std::mem::take(leases) {
        let listed = WindowInfo::new(l.window.id.clone(), l.window.title.clone());
        let person = l.owner == PERSON;
        match crate::resolve_window(&l.window.id, Some(&listed), fresh) {
            Ok(r) if !r.ambiguous => { l.window.id = fresh[r.index].id.clone(); resolved.push((l, r.index)); }
            Ok(_) | Err((ErrorCode::Conflict, _)) if person => {
                let same: Vec<usize> = fresh.iter().enumerate().filter(|(_, w)| w.title == l.window.title).map(|(i, _)| i).collect();
                // written down once, when the hold first widens (a hold already widened stays so, and takes in a new window of the title)
                if !l.widened { out.widened.push((l.window.id.clone(), same.len())); }
                for i in same {
                    let window = LeasedWindow { id: fresh[i].id.clone(), title: l.window.title.clone() };
                    resolved.push((WindowLease { serial: l.serial, owner: PERSON.to_string(), window, expires_ms: l.expires_ms, ttl_ms: l.ttl_ms, widened: true }, i));
                }
            }
            // an agent's lease matched by position alone (another window carries its title too) is dropped as it is on `Conflict`: it
            // must never drift onto a same-title window that slid into its place (fail closed for the agent)
            Ok(_) => out.dropped.push((l, Dropped::Ambiguous)),
            Err(_) => out.dropped.push((l, Dropped::Gone)),
        }
    }
    let snapshot: Vec<(String, usize)> = resolved.iter().map(|(l, i)| (l.owner.clone(), *i)).collect();
    for (l, i) in resolved {
        if l.owner != PERSON && snapshot.iter().any(|(o, j)| *j == i && *o != l.owner) { out.dropped.push((l, Dropped::Ambiguous)); continue; }
        // one holder twice on one window (a widened hold over a window it held already): kept once, for the longer
        match leases.iter_mut().find(|k| k.owner == l.owner && k.window.id == l.window.id) {
            Some(k) => { k.expires_ms = k.expires_ms.max(l.expires_ms); k.widened |= l.widened; }
            None => leases.push(l),
        }
    }
    out
}

fn holder_text(owner: &str, name: Option<&str>) -> String {
    if owner == PERSON { TAKEN_BACK.to_string() } else { match name { Some(n) => format!("session {owner} ({n})"), None => format!("session {owner}") } }
}

fn window_plain(id: &str) -> String { format!("window [{}]", crate::token(id)) }

fn window_text(id: &str, title: &str) -> String { format!("window [{}] {}", crate::token(id), crate::quote_title(title)) }

// ---- the hub's side ----

impl<P: Platform> Hub<P> {
    fn name_of(&self, owner: &str) -> Option<String> { self.sessions.get(owner).map(|s| audit_name(&s.name)) }
    pub(super) fn holder_of(&self, owner: &str) -> String { holder_text(owner, self.name_of(owner).as_deref()) }

    /// The app's windows as the platform lists them now.
    fn windows_now(&mut self, sid: Option<&str>, app: &str) -> Result<Vec<WindowInfo>, ErrorCode> {
        match sid { Some(sid) => self.scope(sid), None => self.engine.platform.set_session(None) }
        // an action's or a plan's lease check takes the list made before the hub lock for its decision, while it is fresh and no window
        // lease changed since it was made (F5)
        let unchanged = self.engine.prefetch_tag(app) == Some(self.window_leases.generation(lease_key(app)));
        let listed = match sid.filter(|_| unchanged).and_then(|_| self.engine.prefetched_windows(app)) {
            Some(r) => r,
            None => self.engine.platform.capability(&Capability::Windows { app: app.to_string() }),
        };
        match listed {
            Ok(CapResult::Windows { windows }) => Ok(windows),
            Ok(_) | Err(ErrorCode::Unsupported) => {
                self.engine.set_detail("this platform cannot list the app's windows, so a lease on one window cannot be checked: lease the app".into());
                Err(ErrorCode::Unsupported)
            }
            Err(e) => Err(e),
        }
    }

    /// Whether `sid` holds a lease of either scope on `app` (so an unlocked probe may be made for it).
    pub(super) fn holds_any(&self, sid: &str, app: &str) -> bool {
        let app = lease_key(app);
        self.leases.get(app).is_some_and(|l| l.owner == sid) || self.window_leases.of(app).iter().any(|l| l.owner == sid)
    }

    /// Whether a refusal may quote a held window's title to `sid`: it may read the app under the name it asked for and under the name the
    /// leases are kept by (`App#412` and `App`: a deny on any one instance refuses the bare name, so titles are withheld then too).
    fn titles_for(&mut self, sid: &str, full: &str) -> bool { self.may_see_leases(sid, full) && self.may_see_leases(sid, lease_key(full)) }

    /// Let go of what has lapsed on `app`. Called wherever the app's lease was dropped if it lapsed.
    pub(super) fn expire_window_leases(&mut self, app: &str) {
        let app = lease_key(app);
        let now = self.clock.now_ms();
        let gone: Vec<WindowLease> = {
            let v = self.window_leases.of_mut(app);
            let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(v).into_iter().partition(|l| l.expires_ms > now);
            *v = keep;
            gone
        };
        self.window_leases.tidy(app);
        for l in gone { self.window_lease_ended(app, &l.owner); }
    }

    /// The platform is told a session's leases on the app ended only when it holds nothing there any more.
    fn window_lease_ended(&mut self, app: &str, owner: &str) {
        let app = lease_key(app);
        if owner != PERSON && !self.holds_any(owner, app) { self.engine.platform.lease_ended(app, owner); }
    }

    pub(super) fn window_lease_apps(&self) -> Vec<String> { self.window_leases.apps() }

    pub(super) fn drop_window_leases_of(&mut self, sid: &str) {
        for app in self.window_leases.apps() {
            self.window_leases.of_mut(&app).retain(|l| l.owner != sid);
            self.window_leases.tidy(&app);
        }
    }

    /// Re-point the app's window leases at the windows as they are now, letting go (and writing down) those that cannot be kept.
    fn reconcile_app(&mut self, app: &str, fresh: &[WindowInfo]) {
        let app = lease_key(app);
        let Reconciled { dropped, widened } = reconcile(self.window_leases.of_mut(app), fresh);
        self.window_leases.tidy(app);
        // the person's hold widened: written down (window ids only, never a title), and shown by `lease.list` and `list_windows`
        for (was, n) in widened {
            self.log(PERSON, "lease.window_widened", Some(app), Some(format!("window {}: its title is now on {n} windows, so the person's hold covers all of them", crate::token(&was))), "ok");
        }
        for (l, why) in dropped {
            let (event, result) = match why { Dropped::Gone => ("lease.window_gone", "ok"), Dropped::Ambiguous => ("lease.window_ambiguous", "ok") };
            self.log(&l.owner, event, Some(app), Some(format!("window {}", crate::token(&l.window.id))), result);
            self.window_lease_ended(app, &l.owner);
        }
    }

    /// A foreign window lease on `app` that conflicts with the session taking the whole app, if any.
    fn foreign_window_holder(&self, sid: &str, app: &str) -> Option<&WindowLease> { let app = lease_key(app); self.window_leases.of(app).iter().find(|l| l.owner != sid) }

    /// The check `act_decide` makes in place of "does this session hold the app's lease". With no window lease on the app it is
    /// exactly that (no platform call). Otherwise the windows are read once and the action is judged by where it lands.
    /// A refusal says in the detail who holds what the action needs.
    pub(super) fn authorize(&mut self, sid: &str, app: &str, action: &Action) -> Result<(), ErrorCode> {
        let full = app; let app = lease_key(app);
        let app_owner = self.leases.get(app).map(|l| l.owner.clone());
        if !self.window_leases.any(app) {
            return if app_owner.as_deref() == Some(sid) { Ok(()) } else { Err(self.refuse_no_lease(app, app_owner.as_deref(), None)) };
        }
        // some window of the app is leased: where the action lands decides
        let fresh = self.windows_now(Some(sid), full).map_err(|e| if e == ErrorCode::Unsupported { ErrorCode::NoLease } else { e })?;
        self.reconcile_app(app, &fresh);
        match target_of(action, &fresh) {
            Target::App => {
                let foreign = self.foreign_window_holder(sid, app).map(|l| (l.owner.clone(), l.window.id.clone(), l.window.title.clone()));
                if app_owner.as_deref() == Some(sid) && foreign.is_none() { return Ok(()); }
                let say = |h: &Self, titles: bool| match (&foreign, app_owner.as_deref()) {
                    (Some((o, id, title)), _) => format!("this action is the app's, not one window's, and {} is held by {}", if titles { window_text(id, title) } else { window_plain(id) }, h.holder_of(o)),
                    (None, Some(o)) => format!("{} holds the lease on {} (this action is the app's, not one window's)", h.holder_of(o), crate::shown(app)),
                    (None, None) => "this action is the app's, not one window's: it needs the app's lease".to_string(),
                };
                let by = foreign.as_ref().map(|f| f.0.clone()).or(app_owner.clone());
                let titles = self.titles_for(sid, full); // a window's title only to a session that may read the app
                self.refuse(say(self, titles), say(self, false), by.as_deref());
                Err(ErrorCode::NoLease)
            }
            Target::Windows(ids) => {
                for id in &ids {
                    let own_window = self.window_leases.of(app).iter().any(|l| l.owner == sid && l.window.id == *id);
                    let foreign = self.window_leases.of(app).iter().find(|l| l.owner != sid && l.window.id == *id).map(|l| l.owner.clone());
                    if own_window || (app_owner.as_deref() == Some(sid) && foreign.is_none()) { continue; }
                    let title = fresh.iter().find(|w| w.id == *id).map(|w| w.title.clone()).unwrap_or_default();
                    let say = |h: &Self, titles: bool| {
                        let at = if titles { window_text(id, &title) } else { window_plain(id) };
                        match (&foreign, app_owner.as_deref()) {
                            (Some(o), _) => format!("{at} is held by {}", h.holder_of(o)),
                            (None, Some(o)) if o != sid => format!("{at} is covered by the app's lease, held by {}", h.holder_of(o)),
                            _ => format!("this session holds no lease on {at}: take one (a lease with `window`), or the app's"),
                        }
                    };
                    let by = foreign.clone().or(app_owner.clone().filter(|o| o != sid));
                    let titles = self.titles_for(sid, full);
                    self.refuse(say(self, titles), say(self, false), by.as_deref());
                    return Err(ErrorCode::NoLease);
                }
                Ok(())
            }
        }
    }

    /// A refusal's reason: what the caller is told (a window's title is the app's own text, quoted), and what the audit log keeps (the
    /// window's id only; titles are never written to the log).
    /// `by` is the holder of what the action needed, when there is one.
    fn refuse(&mut self, shown: String, audited: String, by: Option<&str>) {
        self.window_leases.person_detail = (by == Some(PERSON)).then(|| shown.clone());
        self.engine.set_detail(shown);
        self.window_leases.audited = Some(audited);
    }

    /// A lease request refused because `owner` holds what it asked for: the detail, and whether that owner is the person.
    pub(super) fn refuse_held_by(&mut self, detail: String, owner: &str) {
        self.window_leases.person_detail = (owner == PERSON).then(|| detail.clone());
        self.engine.set_detail(detail);
    }

    /// Whether the refusal whose detail is `detail` (the one just taken with `take_detail`) was the person's take-back. Once: it is
    /// cleared by the asking. A detail that is not exactly the one recorded (a later refusal, or none) is not the person's.
    pub fn take_person_refusal(&mut self, detail: Option<&str>) -> bool {
        let p = self.window_leases.person_detail.take();
        p.is_some() && p.as_deref() == detail
    }

    /// The audit wording of the last refusal `authorize` made, once.
    pub(super) fn take_refusal_audit(&mut self) -> Option<String> { self.window_leases.audited.take().or_else(|| self.engine.peek_detail().map(String::from)) }

    /// `no_lease`, with the holder in the detail when another session or the person has the app.
    fn refuse_no_lease(&mut self, app: &str, app_owner: Option<&str>, why: Option<&str>) -> ErrorCode {
        let app = lease_key(app);
        let d = match app_owner {
            Some(o) => format!("{} holds the lease on {}{}", self.holder_of(o), crate::shown(app), why.map(|w| format!(" ({w})")).unwrap_or_default()),
            None => match why { Some(w) => w.to_string(), None => return ErrorCode::NoLease },
        };
        self.refuse(d.clone(), d, app_owner);
        ErrorCode::NoLease
    }

    /// An action by `sid` on `app` succeeded: its window leases there are renewed, for as long as was asked if longer than the default.
    pub(super) fn renew_window_leases(&mut self, sid: &str, app: &str) {
        let app = lease_key(app);
        let now = self.clock.now_ms();
        for l in self.window_leases.of_mut(app).iter_mut().filter(|l| l.owner == sid) { l.expires_ms = now + l.ttl_ms.max(DEFAULT_LEASE_MS); }
    }

    /// What `plan` says when another holder has what the action needs: `Some(why)` is a refused plan (`locked`).
    pub(super) fn plan_conflict(&mut self, sid: &str, app: &str, action: &Action) -> Option<String> {
        let full = app; let app = lease_key(app);
        if !self.window_leases.any(app) { return None; }
        let fresh = self.windows_now(Some(sid), full).ok()?;
        self.reconcile_app(app, &fresh);
        let titles = self.titles_for(sid, full);
        let at = |id: &str, title: &str| if titles { window_text(id, title) } else { window_plain(id) };
        match target_of(action, &fresh) {
            Target::App => self.foreign_window_holder(sid, app).map(|l| format!("{} is held by {}", at(&l.window.id, &l.window.title), self.holder_of(&l.owner))),
            Target::Windows(ids) => ids.iter().find_map(|id| {
                let l = self.window_leases.of(app).iter().find(|l| l.owner != sid && l.window.id == *id)?;
                Some(format!("{} is held by {}", at(id, &l.window.title), self.holder_of(&l.owner)))
            }),
        }
    }

    // ---- taking and letting go ----

    /// What the session's own lease request needs checked when it takes the whole app: nobody else may hold a window of it.
    pub(super) fn window_conflict_for_app(&mut self, sid: &str, app: &str) -> Result<(), ErrorCode> {
        let full = app; let app = lease_key(app);
        if !self.window_leases.any(app) { return Ok(()); }
        if let Ok(fresh) = self.windows_now(Some(sid), full) { self.reconcile_app(app, &fresh); }
        // the whole-app lease needs no read capability, so a window's title is told only to a session that may read the app
        let titles = self.titles_for(sid, full);
        if let Some(l) = self.foreign_window_holder(sid, app) {
            let at = if titles { window_text(&l.window.id, &l.window.title) } else { window_plain(&l.window.id) };
            let (d, owner) = (format!("{at} is held by {}: the app cannot be leased while a window of it is", self.holder_of(&l.owner)), l.owner.clone());
            self.refuse_held_by(d, &owner);
            return Err(ErrorCode::Locked);
        }
        Ok(())
    }

    /// The session takes the app, so what it held of its windows is folded into that.
    pub(super) fn fold_window_leases(&mut self, sid: &str, app: &str) { let app = lease_key(app); self.window_leases.of_mut(app).retain(|l| l.owner != sid); self.window_leases.tidy(app); }

    /// Take (or renew) a lease on `app`: on the whole app with `window` `None`, else on the one window `list_windows` gave that id.
    pub fn lease_scoped(&mut self, sid: &str, app: &str, window: Option<&str>, ttl_ms: Option<u64>) -> Result<Granted, ErrorCode> {
        let Some(window) = window else { return self.lease(sid, app, ttl_ms).map(|ttl_ms| Granted { ttl_ms, window: None }) };
        self.engine.clear_detail();
        let r = self.lease_window_inner(sid, app, window, ttl_ms);
        let detail = Some(format!("window {}", crate::token(window)));
        self.log(sid, "lease.acquire", Some(app), detail, code_of(&r));
        r
    }

    fn lease_window_inner(&mut self, sid: &str, app: &str, window: &str, ttl_ms: Option<u64>) -> Result<Granted, ErrorCode> {
        let full = app; let app = lease_key(app);
        // a read of the app, judged as one before its windows are listed (an app the policy denies must not answer a window title, nor
        // say by `not_found` against `ok` whether it runs)
        self.check_lease_read(sid, full)?;
        let ttl = ttl_ms.unwrap_or(DEFAULT_LEASE_MS).clamp(MIN_LEASE_MS, MAX_LEASE_MS);
        self.drop_if_expired(app);
        let fresh = self.windows_now(Some(sid), full)?;
        self.reconcile_app(app, &fresh);
        self.engine.set_actor(sid);
        let served = self.engine.served_window(full, window);
        let at = crate::resolve_window(window, served.as_ref(), &fresh).map_err(|(code, why)| { self.engine.set_detail(why); code })?;
        let w = fresh[at.index].clone();
        // a window the platform could not place in the app's tree (an X11 window no top-level accessible carries the title of) has an id
        // no element id lies under: a lease on it would cover nothing an agent can act on and still keep every other session off the app
        if !is_position(&w.id) {
            self.engine.set_detail(format!("{} has no place in the app's accessibility tree (no top-level element carries its title), so a lease on it would cover no element: lease the app instead", window_plain(&w.id)));
            return Err(ErrorCode::Unsupported);
        }
        let leased = LeasedWindow { id: w.id.clone(), title: w.title.clone() };
        let now = self.clock.now_ms();
        if let Some(l) = self.leases.get_mut(app) {
            if l.owner != sid {
                let (d, owner) = (format!("{} cannot be leased: the app is held by {}", window_text(&w.id, &w.title), holder_text(&l.owner, self.sessions.get(&l.owner).map(|s| audit_name(&s.name)).as_deref())), l.owner.clone());
                self.refuse_held_by(d, &owner);
                return Err(ErrorCode::Locked);
            }
            // the app lease already covers the window: this renews that
            l.expires_ms = now + ttl;
            l.ttl_ms = ttl;
            return Ok(Granted { ttl_ms: ttl, window: Some(leased) });
        }
        if let Some(l) = self.window_leases.of(app).iter().find(|l| l.owner != sid && l.window.id == w.id) {
            let (d, owner) = (format!("{} is held by {}", window_text(&w.id, &w.title), self.holder_of(&l.owner)), l.owner.clone());
            self.refuse_held_by(d, &owner);
            return Err(ErrorCode::Locked);
        }
        // a window whose title another window of the app carries too could not be told from it at a later check (ids are positions, and
        // the title is what a lease is checked against): such a lease would be dropped as ambiguous at once, or drift. Refused up front,
        // as Linux X11 refuses an `xN` window
        if fresh.iter().filter(|o| o.title == w.title).count() > 1 {
            self.engine.set_detail(format!("another window of the app has the same title as {}, so a lease on it could not be told from that window later: lease the app instead, or give the window a title of its own", window_plain(&w.id)));
            return Err(ErrorCode::Conflict);
        }
        let serial = self.window_leases.next_serial();
        let held = self.window_leases.of_mut(app);
        match held.iter_mut().find(|l| l.owner == sid && l.window.id == w.id) {
            Some(l) => { l.expires_ms = now + ttl; l.ttl_ms = ttl; }
            None => held.push(WindowLease { serial, owner: sid.to_string(), window: leased.clone(), expires_ms: now + ttl, ttl_ms: ttl, widened: false }),
        }
        Ok(Granted { ttl_ms: ttl, window: Some(leased) })
    }

    /// Let go of the lease on one window (or, with `None`, of the app: `release`).
    pub fn release_scoped(&mut self, sid: &str, app: &str, window: Option<&str>) -> Result<(), ErrorCode> {
        let app = lease_key(app);
        let Some(window) = window else { return self.release(sid, app) };
        let r = self.release_window_inner(sid, app, window);
        self.log(sid, "lease.release", Some(app), Some(format!("window {}", crate::token(window))), code_of(&r));
        r
    }

    fn release_window_inner(&mut self, sid: &str, app: &str, window: &str) -> Result<(), ErrorCode> {
        let full = app; let app = lease_key(app);
        self.session(sid)?;
        self.drop_if_expired(app);
        // nothing of this session's to let go: answered without reading the app's windows (a release is no way to list an app the
        // session may not read)
        if !self.window_leases.of(app).iter().any(|l| l.owner == sid) { return Err(ErrorCode::NoLease); }
        if let Ok(fresh) = self.windows_now(Some(sid), full) { self.reconcile_app(app, &fresh); }
        self.engine.set_actor(sid);
        let served = self.engine.served_window(full, window);
        let id = match self.windows_now(Some(sid), full).ok().and_then(|f| crate::resolve_window(window, served.as_ref(), &f).ok().map(|r| f[r.index].id.clone())) {
            Some(id) => id,
            None => window.to_string(), // the window may be gone already: what the session holds under that id can still be let go
        };
        let held = self.window_leases.of_mut(app);
        let before = held.len();
        held.retain(|l| !(l.owner == sid && l.window.id == id));
        let removed = held.len() != before;
        self.window_leases.tidy(app);
        if !removed { return Err(ErrorCode::NoLease); }
        self.window_lease_ended(app, sid);
        Ok(())
    }

    // ---- who holds what, and the person's side ----

    /// Every lease (of `app`, or of every app), as shown to whoever asks. Lapsed ones are gone first, and the windows read again where
    /// the platform can, so a window that closed is not listed as held.
    pub fn leases_list(&mut self, app: Option<&str>) -> Vec<LeaseView> {
        let apps: Vec<String> = match app { Some(a) => vec![lease_key(a).to_string()], None => { let mut v: Vec<String> = self.leases.keys().cloned().chain(self.window_leases.apps()).collect(); v.sort(); v.dedup(); v } };
        let mut out = vec![];
        for a in apps {
            // bookkeeping only: no platform call here, which would hold the hub (and every other session) on a hung app. The window ids
            // are as the last check that read the windows resolved them; a caller that has just listed the windows matches by title
            self.drop_if_expired(&a);
            let now = self.clock.now_ms();
            if let Some(l) = self.leases.get(&a) {
                out.push(LeaseView { app: a.clone(), scope: "app".into(), window: None, holder: l.owner.clone(), name: self.name_of(&l.owner).unwrap_or_default(), expires_in_ms: l.expires_ms.saturating_sub(now), widened: false });
            }
            let mut ws: Vec<LeaseView> = self.window_leases.of(&a).iter().map(|l| LeaseView { app: a.clone(), scope: "window".into(), window: Some(l.window.clone()), holder: l.owner.clone(), name: self.name_of(&l.owner).unwrap_or_default(), expires_in_ms: l.expires_ms.saturating_sub(now), widened: l.widened }).collect();
            ws.sort_by(|x, y| x.window.as_ref().map(|w| &w.id).cmp(&y.window.as_ref().map(|w| &w.id)));
            out.extend(ws);
        }
        out
    }

    /// `leases_list` as a session may see it: only the apps it may read (its own policy, the daemon's policy and the read capability).
    /// The person's bare connection (`sid` `None`) sees every lease, by design: the leases are the person's to manage.
    pub fn leases_list_for(&mut self, sid: Option<&str>, app: Option<&str>) -> Vec<LeaseView> {
        let all = self.leases_list(app);
        let Some(sid) = sid else { return all };
        let mut seen: HashMap<String, bool> = HashMap::new();
        all.into_iter().filter(|v| *seen.entry(v.app.clone()).or_insert_with(|| self.may_see_leases(sid, &v.app))).collect()
    }

    /// The person takes `app` (or one of its windows) back: every lease that covers it is dropped and a hold of the person's is put in
    /// its place for `hold_ms` (default five minutes, at most an hour), so that no session can take it again the next instant.
    /// Returns what was dropped. The person's call: the RPC layer reaches it only from a connection that never had a session.
    pub fn take_back(&mut self, app: &str, window: Option<&str>, hold_ms: Option<u64>) -> Result<Vec<LeaseView>, ErrorCode> {
        let app = lease_key(app);
        let hold = hold_ms.unwrap_or(DEFAULT_HOLD_MS).clamp(MIN_LEASE_MS, MAX_HOLD_MS);
        let r = self.take_back_inner(app, window, hold);
        let detail = Some(format!("{}hold {} s", window.map(|w| format!("window {} ", crate::token(w))).unwrap_or_default(), hold / 1000));
        self.log(PERSON, "lease.take_back", Some(app), detail, code_of(&r));
        r
    }

    fn take_back_inner(&mut self, app: &str, window: Option<&str>, hold: u64) -> Result<Vec<LeaseView>, ErrorCode> {
        let full = app; let app = lease_key(app);
        self.drop_if_expired(app);
        let now = self.clock.now_ms();
        let mut dropped = vec![];
        match window {
            None => {
                dropped = self.leases_list(Some(app)).into_iter().filter(|v| v.holder != PERSON).collect();
                let owners: Vec<String> = dropped.iter().map(|v| v.holder.clone()).collect();
                self.leases.remove(app);
                self.window_leases.of_mut(app).clear();
                self.window_leases.tidy(app);
                for o in owners { self.window_lease_ended(app, &o); }
                self.leases.insert(app.to_string(), Lease { owner: PERSON.to_string(), expires_ms: now + hold, ttl_ms: hold });
            }
            Some(window) => {
                let fresh = self.windows_now(None, full)?;
                self.reconcile_app(app, &fresh);
                let at = crate::resolve_window(window, None, &fresh).map_err(|(code, why)| { self.engine.set_detail(why); code })?;
                let w = fresh[at.index].clone();
                let views = self.leases_list(Some(app));
                dropped = views.into_iter().filter(|v| v.holder != PERSON && v.window.as_ref().is_some_and(|x| x.id == w.id)).collect();
                let serial = self.window_leases.next_serial();
                let held = self.window_leases.of_mut(app);
                held.retain(|l| l.window.id != w.id);
                held.push(WindowLease { serial, owner: PERSON.to_string(), window: LeasedWindow { id: w.id.clone(), title: w.title.clone() }, expires_ms: now + hold, ttl_ms: hold, widened: false });
                for v in &dropped { self.window_lease_ended(app, &v.holder); }
            }
        }
        Ok(dropped)
    }

    /// The person's `take_back` waited for the calls in flight in the app (without the hub lock) and one had not returned in time: the
    /// lease is taken back anyway (the person's word is final, and a hung app must not keep it from them), and the log says so.
    pub fn note_take_back_overran(&mut self, app: &str) {
        let app = lease_key(app);
        self.log(PERSON, "lease.take_back.wait", Some(app), Some("a call decided under the lease was still in the app when the wait ended; the lease was taken back anyway".into()), ErrorCode::Unavailable.as_str());
    }

    /// The person lets go of what `take_back` held: the app's hold and every hold on its windows, or the one window's.
    pub fn give_back(&mut self, app: &str, window: Option<&str>) -> Result<(), ErrorCode> {
        let app = lease_key(app);
        let r = self.give_back_inner(app, window);
        self.log(PERSON, "lease.give_back", Some(app), window.map(|w| format!("window {}", crate::token(w))), code_of(&r));
        r
    }

    fn give_back_inner(&mut self, app: &str, window: Option<&str>) -> Result<(), ErrorCode> {
        let full = app; let app = lease_key(app);
        self.drop_if_expired(app);
        match window {
            None => {
                let mut found = false;
                if self.leases.get(app).is_some_and(|l| l.owner == PERSON) { self.leases.remove(app); found = true; }
                let held = self.window_leases.of_mut(app);
                let before = held.len();
                held.retain(|l| l.owner != PERSON);
                found |= held.len() != before;
                self.window_leases.tidy(app);
                if found { Ok(()) } else { Err(ErrorCode::NotFound) }
            }
            Some(window) => {
                let fresh = self.windows_now(None, full)?;
                self.reconcile_app(app, &fresh);
                let id = crate::resolve_window(window, None, &fresh).map(|r| fresh[r.index].id.clone()).unwrap_or_else(|_| window.to_string());
                let held = self.window_leases.of_mut(app);
                let before = held.len();
                // a hold widened over every window of a shared title is one take-back: giving back any of its windows gives back all of
                // them (its copies share the serial of the hold they came from)
                let serials: Vec<u64> = held.iter().filter(|l| l.owner == PERSON && l.window.id == id && l.widened).map(|l| l.serial).collect();
                held.retain(|l| !(l.owner == PERSON && (l.window.id == id || (l.widened && serials.contains(&l.serial)))));
                let found = held.len() != before;
                self.window_leases.tidy(app);
                if found { Ok(()) } else { Err(ErrorCode::NotFound) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(id: &str, title: &str) -> WindowInfo { WindowInfo::new(id, title).at(0, 0, 100, 100) }
    fn lease(owner: &str, id: &str, title: &str) -> WindowLease { WindowLease { serial: 0, owner: owner.into(), window: LeasedWindow { id: id.into(), title: title.into() }, expires_ms: 10, ttl_ms: 10, widened: false } }

    #[test]
    fn the_generation_moves_on_every_change_of_an_apps_leases_and_only_then() {
        let mut w = WindowLeases::default();
        let grant = |w: &mut WindowLeases, owner: &str, id: &str, title: &str| { let serial = w.next_serial(); w.of_mut("A").push(WindowLease { serial, ..lease(owner, id, title) }); };
        let g0 = w.generation("A");
        assert_eq!(w.generation("A"), g0, "asked again, nothing changed");
        grant(&mut w, "s1", "0", "Notes");
        let g1 = w.generation("A");
        assert_ne!(g1, g0, "granted");
        w.of_mut("A")[0].expires_ms = 99;
        assert_eq!(w.generation("A"), g1, "a renewal is no change");
        grant(&mut w, "s2", "1", "Other");
        assert_eq!(w.generation("B"), w.generation("B"), "another app's own");
        let g2 = w.generation("A");
        assert_ne!(g2, g1);
        // let go and taken again by the same session, on the same window: another lease
        w.of_mut("A").retain(|l| l.owner != "s2");
        grant(&mut w, "s2", "1", "Other");
        let g3 = w.generation("A");
        assert_ne!(g3, g2, "let go and taken again in between two looks");
        w.of_mut("A")[0].window.id = "2".into();
        let g4 = w.generation("A");
        assert_ne!(g4, g3, "moved to another id");
        w.of_mut("A")[0].window.title = "Renamed".into();
        assert_ne!(w.generation("A"), g4, "another title");
    }

    #[test]
    fn an_element_is_in_a_window_when_its_position_runs_through_the_windows() {
        for (el, win, yes) in [("0.2", "0.2", true), ("0.2.1", "0.2", true), ("0.2.1.3", "0.2", true), ("0.20", "0.2", false), ("0.20.1", "0.2", false), ("0.1", "0.2", false), ("1.0", "0", false), ("0", "0", true)] {
            assert_eq!(element_in_window(el, win), yes, "{el} in {win}");
        }
    }

    #[test]
    fn a_target_is_the_window_an_element_is_in_and_the_app_when_no_window_claims_it() {
        let ws = vec![w("0.1", "Notes"), w("0.2", "Report")];
        let click = |id: &str| Action::Click(ElementId(id.into()));
        assert_eq!(target_of(&click("0.2.4.1"), &ws), Target::Windows(vec!["0.2".into()]));
        assert_eq!(target_of(&click("0.1"), &ws), Target::Windows(vec!["0.1".into()]));
        assert_eq!(target_of(&click("0.0.3"), &ws), Target::App, "the menu bar belongs to no window");
        assert_eq!(target_of(&click("e12"), &ws), Target::App, "an id that is not a position says nothing about a window");
        assert_eq!(target_of(&Action::Quit, &ws), Target::App);
        assert_eq!(target_of(&Action::Menu { path: vec!["File".into()] }, &ws), Target::App);
    }

    #[test]
    fn keys_go_to_the_focused_window_and_a_point_to_every_window_it_is_in() {
        let mut a = w("0.1", "Notes");
        a.focused = true;
        let b = w("0.2", "Report");
        let ws = vec![a, b];
        assert_eq!(target_of(&Action::TypeText("x".into()), &ws), Target::Windows(vec!["0.1".into()]));
        assert_eq!(target_of(&Action::Key("cmd+a".into()), &[w("0.1", "Notes")]), Target::App, "no focused window: the app's");
        let at = |x, y| Action::Pointer(crate::Pointer::Hover { at: crate::Spot::Point { x, y } });
        assert_eq!(target_of(&at(5, 5), &ws), Target::Windows(vec!["0.1".into(), "0.2".into()]), "two windows cover it");
        assert_eq!(target_of(&at(500, 5), &ws), Target::App);
    }

    #[test]
    fn a_lease_follows_its_window_by_title_and_is_dropped_when_the_window_is_gone() {
        let mut ls = vec![lease("a", "0.2", "Report")];
        // another window closed before it: the report is now at 0.1
        let dropped = reconcile(&mut ls, &[w("0.1", "Report")]).dropped;
        assert!(dropped.is_empty());
        assert_eq!(ls[0].window.id, "0.1");
        // the report closed and another window slid into its place
        let dropped = reconcile(&mut ls, &[w("0.1", "Other")]).dropped;
        assert_eq!(dropped.len(), 1);
        assert!(ls.is_empty());
        assert_eq!(dropped[0].1, Dropped::Gone);
    }

    #[test]
    fn leases_of_two_holders_that_come_to_name_one_window_are_both_dropped() {
        // two windows titled alike, one lease each; the first closes
        let mut ls = vec![lease("a", "0.1", "Untitled"), lease("b", "0.2", "Untitled")];
        let dropped = reconcile(&mut ls, &[w("0.1", "Untitled")]).dropped;
        assert!(ls.is_empty(), "nobody keeps a window that may not be theirs");
        assert_eq!(dropped.iter().map(|d| d.1).collect::<Vec<_>>(), vec![Dropped::Ambiguous, Dropped::Ambiguous]);
        // one holder with both is not a clash
        let mut ls = vec![lease("a", "0.1", "Untitled")];
        assert!(reconcile(&mut ls, &[w("0.1", "Untitled")]).dropped.is_empty());
        assert_eq!(ls.len(), 1);
    }

    fn held(ls: &[WindowLease]) -> Vec<(String, String, bool)> {
        let mut v: Vec<_> = ls.iter().map(|l| (l.owner.clone(), l.window.id.clone(), l.widened)).collect();
        v.sort();
        v
    }

    /// Audit (B): a second window given the person's held title (`Untitled`, a Save As) made `resolve` answer `Conflict`, and the hold
    /// was dropped as gone, after which an agent could take the app. Mutation check: map the person's `Conflict` back to `Gone` (or drop the
    /// `ambiguous` arm) and this fails.
    #[test]
    fn the_persons_hold_is_widened_never_dropped_when_its_title_comes_to_be_shared() {
        // the held window closed and two others carry its title: resolve cannot tell which (Conflict)
        let mut ls = vec![lease(PERSON, "0.2", "Untitled")];
        let r = reconcile(&mut ls, &[w("0.1", "Untitled"), w("0.3", "Untitled"), w("0.4", "Other")]);
        assert!(r.dropped.is_empty(), "the person's hold is never let go on a guess");
        assert_eq!(r.widened, vec![("0.2".to_string(), 2)]);
        assert_eq!(held(&ls), vec![(PERSON.into(), "0.1".into(), true), (PERSON.into(), "0.3".into(), true)]);
        // looked at again: still both, and not written down twice
        let r = reconcile(&mut ls, &[w("0.1", "Untitled"), w("0.3", "Untitled"), w("0.4", "Other")]);
        assert!(r.dropped.is_empty() && r.widened.is_empty(), "widened once");
        assert_eq!(ls.len(), 2);
        // one of them closes: the hold folds back onto the one left, still marked as widened
        let r = reconcile(&mut ls, &[w("0.1", "Untitled"), w("0.3", "Other")]);
        assert!(r.dropped.is_empty());
        assert_eq!(held(&ls), vec![(PERSON.into(), "0.1".into(), true)]);
    }

    #[test]
    fn the_persons_hold_does_not_drift_to_a_same_title_window_at_its_id() {
        // the window at the id still carries the title, but so does another: a match by position alone, so the hold widens
        let mut ls = vec![lease(PERSON, "0.1", "Untitled")];
        let r = reconcile(&mut ls, &[w("0.1", "Untitled"), w("0.2", "Untitled")]);
        assert_eq!(r.widened, vec![("0.1".to_string(), 2)]);
        assert_eq!(held(&ls), vec![(PERSON.into(), "0.1".into(), true), (PERSON.into(), "0.2".into(), true)]);
        // an agent's lease in the same place is dropped: by position alone it may be another window now (fail closed for the agent).
        // Three windows of one title: the first closed and the others moved up, so `0.1` now carries the title but is not the window leased.
        // Mutation check: keep an ambiguous agent match (`Ok(r) if !(person && r.ambiguous)`) and this fails.
        let mut ls = vec![lease("a", "0.1", "Untitled")];
        let r = reconcile(&mut ls, &[w("0.1", "Untitled"), w("0.2", "Untitled"), w("0.3", "Untitled")]);
        assert_eq!(r.dropped.iter().map(|d| (d.0.owner.as_str(), d.1)).collect::<Vec<_>>(), vec![("a", Dropped::Ambiguous)]);
        assert!(ls.is_empty() && r.widened.is_empty());
    }

    #[test]
    fn an_agents_lease_that_cannot_be_told_apart_is_dropped_and_gives_way_to_the_persons_widened_hold() {
        // fail closed for the agent: its window closed and two carry its title
        let mut ls = vec![lease("a", "0.2", "Untitled")];
        let r = reconcile(&mut ls, &[w("0.1", "Untitled"), w("0.3", "Untitled")]);
        assert_eq!(r.dropped.iter().map(|d| d.1).collect::<Vec<_>>(), vec![Dropped::Gone]);
        assert!(ls.is_empty());
        // the person's hold widens over a window an agent holds: the agent's lease is let go, the person's kept
        let mut ls = vec![lease(PERSON, "0.1", "Untitled"), lease("a", "0.2", "Untitled")];
        let r = reconcile(&mut ls, &[w("0.1", "Untitled"), w("0.2", "Untitled")]);
        assert_eq!(r.dropped.iter().map(|d| (d.0.owner.as_str(), d.1)).collect::<Vec<_>>(), vec![("a", Dropped::Ambiguous)]);
        assert_eq!(held(&ls), vec![(PERSON.into(), "0.1".into(), true), (PERSON.into(), "0.2".into(), true)]);
        // a person's hold and an agent's that come to name one window: the person's is kept (it used to be dropped with the agent's)
        let mut ls = vec![lease(PERSON, "0.1", "Report"), lease("a", "0.2", "Report")];
        let r = reconcile(&mut ls, &[w("0.1", "Report")]);
        assert_eq!(r.dropped.iter().map(|d| d.0.owner.as_str()).collect::<Vec<_>>(), vec!["a"]);
        assert_eq!(held(&ls), vec![(PERSON.into(), "0.1".into(), false)]);
    }
}
