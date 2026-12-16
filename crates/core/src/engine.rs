use crate::{Action, Api, Check, ErrorCode, Metrics, Node, Outcome, Platform, Policy};
use std::time::Instant;

/// Wraps a `Platform` with policy, timing, focus-steal detection and metrics.
/// Every read and action goes through here, so the counters are honest.
pub struct Engine<P: Platform> {
    pub platform: P,
    pub policy: Policy,
    pub metrics: Metrics,
}

impl<P: Platform> Engine<P> {
    pub fn new(platform: P, policy: Policy) -> Self {
        Self { platform, policy, metrics: Metrics::default() }
    }

    /// Daemon-level policy check (counts a block). Used by callers that go around `tree`/`act`.
    pub fn check(&mut self, app: &str) -> Result<(), ErrorCode> {
        if self.policy.allows(app) {
            Ok(())
        } else {
            self.metrics.policy_blocks += 1;
            Err(ErrorCode::PolicyBlocked)
        }
    }

    pub fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> {
        self.check(app)?;
        let t0 = Instant::now();
        let node = self.platform.tree(app)?;
        self.metrics.reads += 1;
        self.metrics.read_ms += t0.elapsed().as_millis() as u64;
        self.metrics.read_bytes += node.render().len() as u64;
        Ok(node)
    }

    pub fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        self.check(app)?;
        let before = self.platform.frontmost();
        let t0 = Instant::now();
        let result = self.platform.act(app, action);
        let ms = t0.elapsed().as_millis() as u64;
        let after = self.platform.frontmost();

        self.metrics.actions += 1;
        self.metrics.action_ms += ms;
        let stolen = matches!((&before, &after), (Some(b), Some(a)) if a != b);
        if stolen {
            self.metrics.focus_steals += 1;
        }
        match result {
            Ok(mut o) => {
                o.elapsed_ms = ms;
                o.focus_stolen = stolen;
                if !o.verified {
                    self.metrics.unverified_actions += 1;
                }
                Ok(o)
            }
            Err(e) => {
                if e == ErrorCode::VerifyFailed {
                    self.metrics.verify_failures += 1;
                }
                Err(e)
            }
        }
    }
}

impl<P: Platform> Api for Engine<P> {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> { Engine::tree(self, app) }
    fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { Engine::act(self, app, action) }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { Ok(self.platform.diagnostics()) }
    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { Ok(self.metrics.clone()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ElementId, FakePlatform};

    fn append(id: &str, t: &str) -> Action { Action::AppendText(ElementId(id.into()), t.into()) }

    #[test]
    fn policy_blocks_before_touching_platform() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec!["TextEdit".into()]));
        assert_eq!(e.tree("TextEdit").unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.act("TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.metrics.policy_blocks, 2);
        assert_eq!(e.metrics.reads + e.metrics.actions, 0);
    }

    #[test]
    fn broken_policy_blocks_everything() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::broken());
        assert_eq!(e.tree("TextEdit").unwrap_err(), ErrorCode::PolicyBlocked);
    }

    #[test]
    fn verified_append_reports_diff_and_no_steal() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        let o = e.act("TextEdit", &append("0.1", "hello")).unwrap();
        assert!(o.verified && !o.focus_stolen);
        assert_eq!(o.before.as_deref(), Some(""));
        assert_eq!(o.after.as_deref(), Some("hello"));
        assert_eq!(e.metrics.focus_steals, 0);
        assert_eq!(e.tree("TextEdit").unwrap().find_by_id("0.1").unwrap().value.as_deref(), Some("hello"));
    }

    #[test]
    fn focus_steal_is_counted() {
        let mut p = FakePlatform::new("TextEdit");
        p.steal_focus = true;
        let mut e = Engine::new(p, Policy::deny(vec![]));
        let o = e.act("TextEdit", &append("0.1", "x")).unwrap();
        assert!(o.focus_stolen);
        assert_eq!(e.metrics.focus_steals, 1);
    }

    #[test]
    fn verify_failure_is_counted() {
        let mut p = FakePlatform::new("TextEdit");
        p.corrupt_writes = true;
        let mut e = Engine::new(p, Policy::deny(vec![]));
        assert_eq!(e.act("TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::VerifyFailed);
        assert_eq!(e.metrics.verify_failures, 1);
    }

    #[test]
    fn click_is_counted_unverified() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        let o = e.act("TextEdit", &Action::Click(ElementId("0.0".into()))).unwrap();
        assert!(!o.verified);
        assert_eq!(e.metrics.unverified_actions, 1);
    }

    #[test]
    fn missing_element_is_not_found() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        assert_eq!(e.act("TextEdit", &append("9.9", "x")).unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn reads_are_counted() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        e.tree("TextEdit").unwrap();
        assert_eq!(e.metrics.reads, 1);
        assert!(e.metrics.read_bytes > 0);
    }
}
