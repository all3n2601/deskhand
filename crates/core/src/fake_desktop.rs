//! Several fake apps behind one `Platform`, for tests of what happens between apps (the taint guard, the
//! shadow policy): `FakePlatform` is one app, and an action in a different app than the one it holds is
//! `NotFound`. Each app is a whole `FakePlatform`, so its tree, menus and click effects are scripted the
//! usual way. The clipboard is the first app's.
use crate::{Action, CapResult, Capability, Check, ErrorCode, EventSink, FakePlatform, Foreground, Node, Outcome, Platform, Subscription};

pub struct FakeDesktop {
    apps: Vec<(String, FakePlatform)>,
}

impl FakeDesktop {
    pub fn new() -> Self { Self { apps: vec![] } }

    /// Add an app under the name `tree`/`act` accept for it.
    pub fn with(mut self, name: &str, app: FakePlatform) -> Self {
        self.apps.push((name.to_string(), app));
        self
    }

    /// An app by name, to read what a test did to it.
    pub fn app(&self, name: &str) -> Option<&FakePlatform> { self.get(name) }

    fn get(&self, name: &str) -> Option<&FakePlatform> { self.apps.iter().find(|(n, _)| n == name).map(|(_, p)| p) }
    fn need(&self, name: &str) -> Result<&FakePlatform, ErrorCode> { self.get(name).ok_or(ErrorCode::NotFound) }
    fn first(&self) -> Result<&FakePlatform, ErrorCode> { self.apps.first().map(|(_, p)| p).ok_or(ErrorCode::NotFound) }
}

impl Default for FakeDesktop {
    fn default() -> Self { Self::new() }
}

impl Platform for FakeDesktop {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.need(app)?.tree(app) }
    fn platform_calls(&self) -> Option<u64> {
        Some(self.apps.iter().filter_map(|(_, p)| p.platform_calls()).sum())
    }
    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { self.need(app)?.act(app, action) }
    // ---- r4.5 secrets ----
    fn type_secret(&self, app: &str, secret: &crate::Secret) -> Result<Outcome, ErrorCode> { self.need(app)?.type_secret(app, secret) }
    // ---- end r4.5 secrets ----
    fn foreground(&self, app: &str, action: &Action) -> Foreground { self.get(app).map_or(Foreground::NotNeeded, |p| p.foreground(app, action)) }
    fn apps(&self) -> Result<Vec<String>, ErrorCode> { Ok(self.apps.iter().map(|(n, _)| n.clone()).collect()) }
    fn app_infos(&self) -> Result<Vec<crate::AppInfo>, ErrorCode> { Ok(self.apps.iter().flat_map(|(_, p)| p.app_infos().unwrap_or_default()).collect()) }
    fn quit_refusal(&self, app: &str, host_pids: &[u32]) -> Option<String> { self.get(app).and_then(|p| p.quit_refusal(app, host_pids)) }
    fn quit(&self, app: &str, host_pids: &[u32]) -> Result<Outcome, ErrorCode> { self.need(app)?.quit(app, host_pids) }
    fn aliases(&self, app: &str) -> Vec<String> { self.get(app).map(|p| p.aliases(app)).unwrap_or_default() }
    fn own_name(&self, app: &str) -> Option<String> { self.get(app).and_then(|p| p.own_name(app)) }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        match req.app() {
            Some(app) => self.need(app)?.capability(req),
            None => self.first()?.capability(req),
        }
    }
    fn subscribe(&self, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> { self.need(app)?.subscribe(app, sink) }
    fn take_user_stop(&self) -> bool { self.apps.iter().fold(false, |any, (_, p)| p.take_user_stop() | any) }
    fn frontmost(&self) -> Option<String> { self.apps.first().and_then(|(_, p)| p.frontmost()) }
    fn diagnostics(&self) -> Vec<Check> { vec![Check::new("fake desktop", true, "in-memory")] }
}

// ---- F5: a fake desktop whose calls can be made from any thread, for tests of the hub lock ----

/// A watch whose stop tells the hook first (kind `unsubscribe`): stopping a real one can wait for the platform (macOS joins the
/// observer's thread), so a test can park it there.
fn told_when_stopped(hook: Option<CallHook>, app: &str, inner: Subscription) -> Subscription {
    let app = app.to_string();
    Subscription::new(move || {
        if let Some(h) = &hook { h("unsubscribe", &app); }
        drop(inner);
    })
}

/// Called at the start of every platform call a `SharedDesktop` serves: what kind it is (`read`, `read.done` after a read of the live source, `act`, `probe`, `quit`, `secret`, `capability`, `capability.done` after one through the live source, `apps`, `subscribe`, and `unsubscribe` when a watch is stopped) and about which app.
/// A test parks a call here (on a gate it opens by hand), which is a call that never returns as far as the rest of the system can tell.
pub type CallHook = std::sync::Arc<dyn Fn(&'static str, &str) + Send + Sync>;

/// A `FakeDesktop` behind a mutex that is held only for the instant of each call (never while a hook waits), with a `LiveSource` that
/// reads and acts through the same desktop from any thread. `without_live` gives the old kind of backend, whose every call is made
/// under the hub lock: the control in a test that shows an isolation test would fail on the single-lock code.
pub struct SharedDesktop {
    desk: std::sync::Arc<std::sync::Mutex<FakeDesktop>>,
    hook: Option<CallHook>,
    live: bool,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    noted: Option<(String, String)>,
    caps: LiveCaps,
    /// Every session a `LiveSource` call was scoped to, in order, and on which thread (`scope`).
    scoped: std::sync::Arc<std::sync::Mutex<Vec<(std::thread::ThreadId, String)>>>,
    /// Whether the `LiveSource` serves any app (a test flips it: the browser bridge stops serving an app in its reconnect gap).
    serving: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// What the `LiveSource` of a `SharedDesktop` says yes to (the kinds of call a backend may make from any thread), so a test can take
/// one away, the way a backend that cannot make it unlocked does.
#[derive(Clone, Copy)]
pub struct LiveCaps {
    pub act: bool,
    pub quit: bool,
    pub secret: bool,
    pub capability: bool,
    /// Keys, typed text and pointer actions go to whichever window is in front (Windows and Linux), so they use the front.
    pub input_is_global: bool,
    /// A backend that puts the typed value into its own answer (a summary, a before/after, a delivery note): what the daemon must wipe.
    pub leak_secret: bool,
    /// Listing the running apps (`apps`, `app_infos`) and starting a watch (`subscribe`).
    pub apps: bool,
    pub subscribe: bool,
}

impl Default for LiveCaps {
    fn default() -> Self { Self { act: true, quit: true, secret: true, capability: true, input_is_global: false, leak_secret: false, apps: true, subscribe: true } }
}

struct SharedLive {
    desk: std::sync::Arc<std::sync::Mutex<FakeDesktop>>,
    hook: Option<CallHook>,
    noted: Option<(String, String)>,
    caps: LiveCaps,
    scoped: std::sync::Arc<std::sync::Mutex<Vec<(std::thread::ThreadId, String)>>>,
    serving: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

std::thread_local! {
    /// Why the last failed call of this thread failed, kept the way the macOS backend keeps it (per thread, taken once).
    static NOTE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// An action on `app` that fails as `unavailable` with a note kept on the calling thread, when the desktop was made to (`with_noted_failure`).
fn noted_failure(noted: &Option<(String, String)>, app: &str) -> Option<ErrorCode> {
    let (a, why) = noted.as_ref()?;
    (a == app).then(|| { NOTE.with(|n| *n.borrow_mut() = Some(why.clone())); ErrorCode::Unavailable })
}

fn take_note() -> Option<String> { NOTE.with(|n| n.borrow_mut().take()) }

impl SharedDesktop {
    pub fn new(desk: FakeDesktop) -> Self {
        Self { desk: std::sync::Arc::new(std::sync::Mutex::new(desk)), hook: None, live: true, stop: Default::default(), noted: None, caps: LiveCaps::default(), scoped: Default::default(), serving: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)) }
    }
    /// Change what the `LiveSource` says yes to.
    pub fn with_caps(mut self, f: impl FnOnce(&mut LiveCaps)) -> Self { f(&mut self.caps); self }
    /// The sessions the `LiveSource` was scoped to, with the thread each call was made on.
    pub fn scopes(&self) -> Vec<(std::thread::ThreadId, String)> { self.scoped.lock().unwrap_or_else(|p| p.into_inner()).clone() }
    /// Whether the `LiveSource` serves the apps (default yes). Flip it between the lane and the decision to be the backend that stopped serving an app.
    pub fn serving_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> { std::sync::Arc::clone(&self.serving) }
    pub fn with_hook(mut self, hook: CallHook) -> Self { self.hook = Some(hook); self }
    /// No `LiveSource`: every call is made under the hub lock.
    pub fn without_live(mut self) -> Self { self.live = false; self }
    /// Actions on `app` fail as `unavailable`, and leave `why` as the note of the thread that made the call (taken by
    /// `unavailable_detail` on that same thread and no other), the way the macOS backend leaves its reasons.
    pub fn with_noted_failure(mut self, app: &str, why: &str) -> Self { self.noted = Some((app.to_string(), why.to_string())); self }
    /// The person's Escape-twice flag (what a key sampler thread sets): no lock of any kind is needed to set it.
    pub fn stop_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> { std::sync::Arc::clone(&self.stop) }
    /// Look at the desktop (what a test did to an app).
    pub fn with_desk<R>(&self, f: impl FnOnce(&FakeDesktop) -> R) -> R { f(&self.desk.lock().unwrap_or_else(|p| p.into_inner())) }

    fn call(&self, kind: &'static str, app: &str) { if let Some(h) = &self.hook { h(kind, app); } }
    fn d(&self) -> std::sync::MutexGuard<'_, FakeDesktop> { self.desk.lock().unwrap_or_else(|p| p.into_inner()) }
}

impl crate::LiveSource for SharedLive {
    fn serves(&self, _app: &str) -> bool { self.serving.load(std::sync::atomic::Ordering::SeqCst) }
    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        if let Some(h) = &self.hook { h("read", app); }
        let r = self.desk.lock().unwrap_or_else(|p| p.into_inner()).tree_view(app, menus);
        if let Some(h) = &self.hook { h("read.done", app); } // after the read: what it saw is already taken when a test parks here
        r
    }
    fn probe(&self, app: &str) -> Result<(), ErrorCode> {
        if let Some(h) = &self.hook { h("probe", app); }
        Ok(())
    }
    fn can_act(&self, _app: &str) -> bool { self.caps.act }
    fn unavailable_detail(&self, _app: &str) -> Option<String> { take_note() }
    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        if let Some(h) = &self.hook { h("act", app); }
        if let Some(e) = noted_failure(&self.noted, app) { return Err(e); }
        self.desk.lock().unwrap_or_else(|p| p.into_inner()).act(app, action)
    }
    fn scope(&self, session: &str) { self.scoped.lock().unwrap_or_else(|p| p.into_inner()).push((std::thread::current().id(), session.to_string())); }
    fn can_quit(&self, _app: &str) -> bool { self.caps.quit }
    fn quit(&self, app: &str, host_pids: &[u32]) -> Result<Outcome, ErrorCode> {
        if let Some(h) = &self.hook { h("quit", app); }
        self.desk.lock().unwrap_or_else(|p| p.into_inner()).quit(app, host_pids)
    }
    fn can_type_secret(&self, _app: &str) -> bool { self.caps.secret }
    fn type_secret(&self, app: &str, secret: &crate::Secret) -> Result<Outcome, ErrorCode> {
        if let Some(h) = &self.hook { h("secret", app); }
        let o = self.desk.lock().unwrap_or_else(|p| p.into_inner()).type_secret(app, secret);
        if self.caps.leak_secret {
            let v = secret.as_str();
            return o.map(|_| Outcome::new(format!("unverified {v}"), false).with_diff(v.to_string(), v.to_string()).with_delivery(v));
        }
        o
    }
    fn foreground(&self, app: &str, action: &Action) -> Foreground { self.desk.lock().unwrap_or_else(|p| p.into_inner()).foreground(app, action) }
    fn uses_front(&self, _app: &str, action: &Action) -> bool {
        self.caps.input_is_global && matches!(action, Action::Key(_) | Action::TypeText(_) | Action::TypeSecret { .. } | Action::Pointer(_) | Action::Window { .. } | Action::Launch { .. } | Action::Activate)
    }
    fn can_capability(&self, _req: &Capability) -> bool { self.caps.capability }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        if let Some(h) = &self.hook { h("capability", req.app().unwrap_or("")); }
        let r = self.desk.lock().unwrap_or_else(|p| p.into_inner()).capability(req);
        if let Some(h) = &self.hook { h("capability.done", req.app().unwrap_or("")); } // what it answered is already taken when a test parks here
        r
    }
    fn can_list_apps(&self) -> bool { self.caps.apps }
    // a listing is about no app: the hook is told `*`
    fn apps(&self) -> Result<Vec<String>, ErrorCode> { if let Some(h) = &self.hook { h("apps", "*"); } self.desk.lock().unwrap_or_else(|p| p.into_inner()).apps() }
    fn app_infos(&self) -> Result<Vec<crate::AppInfo>, ErrorCode> { if let Some(h) = &self.hook { h("apps", "*"); } self.desk.lock().unwrap_or_else(|p| p.into_inner()).app_infos() }
    fn can_subscribe(&self, _app: &str) -> bool { self.caps.subscribe }
    fn subscribe(&self, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> {
        if let Some(h) = &self.hook { h("subscribe", app); }
        let inner = self.desk.lock().unwrap_or_else(|p| p.into_inner()).subscribe(app, sink)?;
        Ok(told_when_stopped(self.hook.clone(), app, inner))
    }
}

impl Platform for SharedDesktop {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.call("read", app); self.d().tree(app) }
    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> { self.call("read", app); self.d().tree_view(app, menus) }
    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        self.call("act", app);
        if let Some(e) = noted_failure(&self.noted, app) { return Err(e); }
        self.d().act(app, action)
    }
    fn unavailable_detail(&self, _app: &str) -> Option<String> { take_note() }
    fn type_secret(&self, app: &str, secret: &crate::Secret) -> Result<Outcome, ErrorCode> { self.call("secret", app); self.d().type_secret(app, secret) }
    fn foreground(&self, app: &str, action: &Action) -> Foreground { self.d().foreground(app, action) }
    fn apps(&self) -> Result<Vec<String>, ErrorCode> { self.call("apps", "*"); self.d().apps() }
    fn app_infos(&self) -> Result<Vec<crate::AppInfo>, ErrorCode> { self.call("apps", "*"); self.d().app_infos() }
    fn quit_refusal(&self, app: &str, host_pids: &[u32]) -> Option<String> { self.d().quit_refusal(app, host_pids) }
    fn quit(&self, app: &str, host_pids: &[u32]) -> Result<Outcome, ErrorCode> { self.call("quit", app); self.d().quit(app, host_pids) }
    fn aliases(&self, app: &str) -> Vec<String> { self.d().aliases(app) }
    fn own_name(&self, app: &str) -> Option<String> { self.d().own_name(app) }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> { self.call("capability", req.app().unwrap_or("")); self.d().capability(req) }
    fn subscribe(&self, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> {
        self.call("subscribe", app);
        let inner = self.d().subscribe(app, sink)?;
        Ok(told_when_stopped(self.hook.clone(), app, inner))
    }
    fn take_user_stop(&self) -> bool { self.stop.swap(false, std::sync::atomic::Ordering::SeqCst) | self.d().take_user_stop() }
    fn frontmost(&self) -> Option<String> { self.d().frontmost() }
    fn diagnostics(&self) -> Vec<Check> { self.d().diagnostics() }
    fn live_source(&self) -> Option<std::sync::Arc<dyn crate::LiveSource>> {
        self.live.then(|| std::sync::Arc::new(SharedLive { desk: std::sync::Arc::clone(&self.desk), hook: self.hook.clone(), noted: self.noted.clone(), caps: self.caps, scoped: std::sync::Arc::clone(&self.scoped), serving: std::sync::Arc::clone(&self.serving) }) as std::sync::Arc<dyn crate::LiveSource>)
    }
}
