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
