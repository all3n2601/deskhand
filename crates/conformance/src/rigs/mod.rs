//! The backends the suite runs against. To add one, write a rig like these (a fixture in the backend's own
//! terms, a `Caps`, and the two app-side hooks) and list it in `tests/conformance.rs`.
mod fake;
mod linux;
mod windows;

pub use fake::Fake;
pub use linux::{Linux, LinuxX11};
pub use windows::Windows;

use crate::{Opts, Subject};
use deskhand_core::{Action, Api, Capability, CapResult, Check, Engine, ErrorCode, Metrics, Node, Outcome, Platform};

/// An `Engine` over any platform, with the two hooks that change the app behind the platform's back.
pub struct Rig<P: Platform> {
    pub engine: Engine<P>,
    pub shift: fn(&P),
    pub dialog: fn(&P),
    pub background: fn(&P),
    /// Stage "the fixture app comes to the front by itself after this many ms" (`true`: by the person's own hand). `None`:
    /// the rig cannot.
    pub late_front: Option<fn(&P, u64, bool) -> bool>,
    /// Put texts on the fixture's screen for the recogniser (`Subject::show_on_screen`). `None`: no recogniser to feed.
    pub screen: Option<ScreenFn<P>>,
}

/// Puts `(text, confidence, x, y, w, h)` texts where the platform's mock recogniser will see them.
pub type ScreenFn<P> = fn(&P, &[(&str, f32, i32, i32, i32, i32)]);

impl<P: Platform> Rig<P> {
    pub fn boxed(engine: Engine<P>, shift: fn(&P), dialog: fn(&P), background: fn(&P)) -> Box<dyn Subject>
    where
        P: 'static,
    {
        Box::new(Self { engine, shift, dialog, background, late_front: None, screen: None })
    }

    /// `boxed_with_late_front`, for a backend whose recogniser the suite can feed (`Subject::show_on_screen`).
    pub fn boxed_with_screen(engine: Engine<P>, shift: fn(&P), dialog: fn(&P), background: fn(&P), late_front: fn(&P, u64, bool) -> bool, screen: ScreenFn<P>) -> Box<dyn Subject>
    where
        P: 'static,
    {
        Box::new(Self { engine, shift, dialog, background, late_front: Some(late_front), screen: Some(screen) })
    }

    /// `boxed`, for a backend whose focus watch the suite can drive.
    pub fn boxed_with_late_front(engine: Engine<P>, shift: fn(&P), dialog: fn(&P), background: fn(&P), late_front: fn(&P, u64, bool) -> bool) -> Box<dyn Subject>
    where
        P: 'static,
    {
        Box::new(Self { engine, shift, dialog, background, late_front: Some(late_front), screen: None })
    }
}

/// The engine the rigs wrap every platform in.
pub fn engine<P: Platform>(platform: P, opts: &Opts) -> Engine<P> {
    Engine::new(platform, opts.policy.clone()).with_self_heal(opts.self_heal).with_focus_restore(opts.restore_focus)
}

impl<P: Platform> Api for Rig<P> {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> { Api::tree(&mut self.engine, app) }
    fn tree_view(&mut self, app: &str, menus: bool) -> Result<Node, ErrorCode> { Api::tree_view(&mut self.engine, app, menus) }
    fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { Api::act(&mut self.engine, app, action) }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { Api::diagnostics(&mut self.engine) }
    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { Api::metrics(&mut self.engine) }
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { Api::apps(&mut self.engine) }
    fn app_infos(&mut self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> { Api::app_infos(&mut self.engine) }
    fn capability(&mut self, req: &Capability) -> Result<CapResult, ErrorCode> { Api::capability(&mut self.engine, req) }
    fn error_detail(&mut self) -> Option<String> { Api::error_detail(&mut self.engine) } // why a refusal came, where the backend says
    fn set_approval_id(&mut self, id: Option<String>) { Api::set_approval_id(&mut self.engine, id) }
    fn risky_mode(&mut self) -> Option<deskhand_core::RiskyMode> { Api::risky_mode(&mut self.engine) }
    fn approval_notice(&mut self) -> Option<deskhand_core::ApprovalNotice> { Api::approval_notice(&mut self.engine) }
    fn plan(&mut self, app: &str, action: &Action) -> Result<deskhand_core::Plan, ErrorCode> { Api::plan(&mut self.engine, app, action) } // wave3/windows: a dry run is part of the surface
}

impl<P: Platform> Subject for Rig<P> {
    fn shift_ui(&mut self) { (self.shift)(&self.engine.platform) }
    fn open_dialog(&mut self) { (self.dialog)(&self.engine.platform) }
    fn put_in_background(&mut self) { (self.background)(&self.engine.platform) }
    fn app_takes_the_front_later(&mut self, after_ms: u64, by_person: bool) -> bool {
        self.late_front.is_some_and(|f| f(&self.engine.platform, after_ms, by_person))
    }
    fn front(&self) -> Option<String> { self.engine.platform.frontmost() }
    fn show_on_screen(&mut self, words: &[(&str, f32, i32, i32, i32, i32)]) -> bool {
        match self.screen { Some(f) => { f(&self.engine.platform, words); true } None => false }
    }
    fn detail(&mut self) -> Option<String> { self.engine.take_detail() }
}
