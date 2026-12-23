//! R5.5: a read split in two (the checks, then the platform's answer) is the same read. The hub's `read_start` and `read_finish`
//! are what the daemon runs around a platform call made without the hub lock; these tests run them by hand, with other
//! sessions' calls in between, and compare with `tree_view` and `tree_read`.
use crate::*;
use std::sync::Arc;

/// A one-app platform that hands out a `LiveSource` (the app's tree as it was made) and reports cache counters.
struct Live {
    inner: FakePlatform,
    stats: CacheStats,
}

struct Source(Node);

impl LiveSource for Source {
    fn tree_view(&self, _app: &str, menus: bool) -> Result<Node, ErrorCode> { Ok(if menus { self.0.clone() } else { self.0.compact() }) }
}

impl Platform for Live {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.inner.tree(app) }
    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { self.inner.act(app, action) }
    fn live_source(&self) -> Option<Arc<dyn LiveSource>> { Some(Arc::new(Source(self.inner.tree("TextEdit").unwrap()))) }
    fn cache_stats(&self) -> CacheStats { self.stats }
}

fn hub() -> (Hub<Live>, MemoryLog) {
    let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![Node::new("", "AXTextArea").with_value("hi")])]);
    t.assign_ids();
    let log = MemoryLog::new();
    let platform = Live { inner: FakePlatform::with_tree("TextEdit", t), stats: CacheStats { hits: 7, misses: 3 } };
    (Hub::new(Engine::new(platform, Policy::deny(vec![])), Box::new(ManualClock::new(1_000)), Box::new(log.clone())), log)
}

fn fetch(h: &mut Hub<Live>, sid: &str, mode: ReadMode) -> (ReadJob, crate::hub::Fetched) {
    match h.read_start(sid, "TextEdit", true, mode) {
        ReadStart::Fetch(job) => { let f = job.fetch(); (job, f) }
        ReadStart::Done(r) => panic!("refused: {r:?}"),
    }
}

#[test]
fn the_backends_cache_counters_are_in_the_metrics() {
    let (mut h, _) = hub();
    let s = h.open_session("a", Policy::deny(vec![])).unwrap();
    let m = h.metrics(&s).unwrap();
    assert_eq!((m.window_cache_hits, m.window_cache_misses), (7, 3));
    assert_eq!((m.unlocked_reads, m.hung_app_refusals), (0, 0));
}

#[test]
fn a_split_read_is_counted_audited_and_answered_like_a_whole_one() {
    let (mut whole, whole_log) = hub();
    let (mut split, split_log) = hub();
    let (a, b) = (whole.open_session("a", Policy::deny(vec![])).unwrap(), split.open_session("a", Policy::deny(vec![])).unwrap());
    let w = whole.tree_view(&a, "TextEdit", true).unwrap();
    let (job, f) = fetch(&mut split, &b, ReadMode::View);
    assert!(job.is_unlocked());
    let Ok(ReadAnswer::View(s)) = split.read_finish(job, f) else { panic!("not a view") };
    assert_eq!(w, s);
    let (mw, ms) = (whole.metrics(&a).unwrap(), split.metrics(&b).unwrap());
    assert_eq!((mw.reads, mw.read_bytes), (ms.reads, ms.read_bytes));
    assert_eq!((mw.unlocked_reads, ms.unlocked_reads), (0, 1));
    let lines = |l: &MemoryLog| l.records().into_iter().map(|r| (r.event, r.app, r.result)).collect::<Vec<_>>();
    assert_eq!(lines(&whole_log), lines(&split_log));
}

#[test]
fn another_sessions_call_between_the_halves_does_not_take_over_the_read() {
    // what a read leaves behind belongs to the session that asked: the engine's "who is calling" is set again at the end
    let (mut h, _) = hub();
    let (a, b) = (h.open_session("a", Policy::deny(vec![])).unwrap(), h.open_session("b", Policy::deny(vec![])).unwrap());
    let (job, f) = fetch(&mut h, &a, ReadMode::Versioned(None));
    h.tree_view(&b, "TextEdit", true).unwrap(); // b's whole read runs in the gap, and leaves itself as the engine's caller
    let Ok(ReadAnswer::Versioned(TreeRead::Full { version: Some(v), .. })) = h.read_finish(job, f) else { panic!("a numbered read") };
    // a's read was kept for a: asking for what changed since it is answered as a delta of a's version, not as a first read
    match h.tree_read(&a, "TextEdit", true, Some(Base::Version(v))).unwrap() {
        TreeRead::Delta { base, .. } => assert_eq!(base, v),
        other => panic!("a's own read was not kept for a: {other:?}"),
    }
    // and b, who never asked for a numbered read, was not given a's: there is nothing for b to compare with
    assert!(matches!(h.tree_read(&b, "TextEdit", true, Some(Base::Latest)).unwrap(), TreeRead::Full { .. }));
}

#[test]
fn a_refusal_at_the_start_is_audited_and_counted_once_and_never_reaches_the_platform() {
    let (mut h, log) = hub();
    let s = h.open_session("a", Policy::new(Some(vec!["Finder".into()]), vec![])).unwrap(); // may use Finder only
    match h.read_start(&s, "TextEdit", true, ReadMode::View) {
        ReadStart::Done(Err(ErrorCode::PolicyBlocked)) => {}
        ReadStart::Done(other) => panic!("{other:?}"),
        ReadStart::Fetch(_) => panic!("a refused read must not be fetched"),
    }
    assert_eq!(h.metrics(&s).unwrap().policy_blocks, 1);
    assert_eq!(log.records().iter().filter(|r| r.event == "tree" && r.result == "policy_blocked").count(), 1);
}

#[test]
fn a_session_that_closed_between_the_halves_gets_no_answer_and_leaves_no_read_behind() {
    let (mut h, log) = hub();
    let (a, b) = (h.open_session("a", Policy::deny(vec![])).unwrap(), h.open_session("b", Policy::deny(vec![])).unwrap());
    let (job, f) = fetch(&mut h, &a, ReadMode::View);
    h.close_session(&a);
    assert!(matches!(h.read_finish(job, f), Err(ErrorCode::NoSession)));
    assert_eq!(h.metrics(&b).unwrap().unlocked_reads, 0, "a read nobody is waiting for is not counted");
    assert!(log.records().iter().any(|r| r.event == "tree" && r.result == "no_session"));
}

#[test]
fn only_what_goes_through_the_apps_own_elements_is_probed_and_only_with_a_lease() {
    let (mut h, _) = hub();
    let s = h.open_session("a", Policy::deny(vec![])).unwrap();
    let click = Action::Click(ElementId("0.0".into()));
    assert!(h.act_probe(&s, "TextEdit", &click).is_none(), "no lease yet");
    h.lease(&s, "TextEdit", None).unwrap();
    assert!(h.act_probe(&s, "TextEdit", &click).is_some());
    for not_probed in [Action::Key("Return".into()), Action::TypeText("x".into()), Action::Activate, Action::Launch { activate: false }] {
        assert!(h.act_probe(&s, "TextEdit", &not_probed).is_none(), "{not_probed:?}");
    }
    let denied = h.open_session("b", Policy::new(Some(vec!["Finder".into()]), vec![])).unwrap();
    h.lease(&denied, "Finder", None).unwrap();
    assert!(h.act_probe(&denied, "TextEdit", &click).is_none(), "an app the session may not use is never probed");
    assert!(h.metrics(&s).unwrap().policy_blocks == 0, "a probe counts nothing");
}
