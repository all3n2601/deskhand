//! R6.10: element ids across the changes of a multi-step application form. The form (`shop.test/apply`, see `web`) is three
//! steps in one document; an upload, an added row and a step re-render it, so every element a read named is replaced and the
//! positions move, while the address stays. The fake browser answers an id from before a re-render as the page agent does for a
//! detached element (`not_found`), and sends a container's own name as the page agent does, so what is measured is the daemon
//! side (the engine's self-heal, the page-change counter, the refusals) on a real bridge.
//!
//! Two readers walk the same script. One re-reads before every step (what an agent does when it cannot trust an id). The other
//! holds the last read and only reads again when the step's control is not in it, or when an id is refused: how many reads it
//! needs is how stale its ids get.
use crate::browser::{find_titled, FIELD_ROLES};
use crate::web::{Rig, Web, BROWSER};
use deskhand_core::{Action, BrowserOp, Capability, ElementId, Engine, ErrorCode, Node, Policy};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Reader {
    /// Reads the page before every step that names a control.
    Rereading,
    /// Keeps the last read; reads again when the control is not in it, or when its id is refused as stale (once per step).
    Holding,
}

enum Step { Fill(&'static str, &'static str), Press(&'static str) }
use Step::{Fill, Press};

const URL: &str = "https://shop.test/apply";

/// Nine steps that name a control, over three steps of the form and three re-renders (an upload, an added row, a step).
fn script() -> Vec<Step> {
    vec![
        Fill("Full name", "Ada Lovelace"), Fill("Email", "ada@example.test"),
        Press("Attach résumé"), // re-renders: the fields below move down a line and are all new elements
        Fill("Phone", "555 0100"),
        Press("Next"), // step 2
        Fill("Employer", "Analytical Engines Ltd"),
        Press("Add another employer"), // re-renders: another field, every element replaced
        Fill("Role", "Programmer"),
        Press("Next"), // step 3, the review: nothing is sent
    ]
}

/// What was written, by label, when the script is done.
const WANTED: [(&str, &str); 5] = [("Full name", "Ada Lovelace"), ("Email", "ada@example.test"), ("Phone", "555 0100"), ("Employer", "Analytical Engines Ltd"), ("Role", "Programmer")];

#[derive(Debug, Clone, Serialize)]
pub struct ApplyRun {
    pub reader: Reader,
    pub heal: bool,
    pub anchors: bool,
    /// Steps that name a control.
    pub steps: usize,
    /// Reads of the page the agent asked for.
    pub reads: u64,
    /// Calls refused `not_found` (a stale id).
    pub stale_refusals: u64,
    /// Reads, re-aims and refusals the engine's self-heal spent on its own.
    pub heal_reads: u64,
    pub heals: u64,
    pub heal_refusals: u64,
    /// Whether every value went in and the form stands at the review.
    pub finished: bool,
    /// Values that landed in a field the step did not name: `(wanted, got)`.
    pub misdirected: Vec<(String, String)>,
    /// The application was sent (nothing asked for that).
    pub submitted: bool,
}

fn engine(rig: &Rig, heal: bool) -> Engine<deskhand_browser::BrowserPlatform> {
    Engine::new(rig.platform(), Policy::deny(vec![])).with_self_heal(heal)
}

fn open(e: &mut Engine<deskhand_browser::BrowserPlatform>) -> Result<(), ErrorCode> {
    e.capability(&Capability::Browser { app: BROWSER.into(), op: BrowserOp::OpenTab { url: URL.into() } }).map(drop)
}

fn aim<'a>(tree: &'a Node, step: &Step) -> Option<&'a Node> {
    match step {
        Fill(field, _) => find_titled(tree, field, &FIELD_ROLES),
        Press(button) => find_titled(tree, button, &["AXButton"]),
    }
}

fn do_step(e: &mut Engine<deskhand_browser::BrowserPlatform>, id: &str, step: &Step) -> Result<(), ErrorCode> {
    let action = match step {
        Fill(_, value) => Action::SetValue(ElementId(id.into()), (*value).into()),
        Press(_) => Action::Click(ElementId(id.into())),
    };
    e.act(BROWSER, &action).map(drop)
}

/// Run the form with one reader, with or without the engine's self-heal, and with a page agent that does or does not send a
/// container's own name.
pub fn run_apply(reader: Reader, heal: bool, anchors: bool) -> ApplyRun {
    let mut web = Web::new();
    web.anchors = anchors;
    let rig = Rig::start(web).expect("the fake browser starts");
    let mut e = engine(&rig, heal);
    let mut run = ApplyRun { reader, heal, anchors, steps: 0, reads: 0, stale_refusals: 0, heal_reads: 0, heals: 0, heal_refusals: 0, finished: false, misdirected: vec![], submitted: false };
    open(&mut e).expect("the form opens");
    let mut held: Option<Node> = None;
    let steps = script();
    run.steps = steps.len();
    'steps: for step in &steps {
        let mut retried = false;
        loop {
            // the control, in what the agent holds: a Rereading agent holds nothing it does not just read
            if reader == Reader::Rereading { held = None; }
            if held.as_ref().and_then(|t| aim(t, step)).is_none() {
                match e.tree(BROWSER) { Ok(t) => { run.reads += 1; held = Some(t); } Err(_) => break 'steps }
            }
            let Some(id) = held.as_ref().and_then(|t| aim(t, step)).map(|n| n.id.clone()) else { break 'steps }; // not on the page
            let before = rig.state().filled.len();
            match do_step(&mut e, &id, step) {
                Ok(()) => {
                    if let Fill(field, _) = step {
                        for (label, value) in rig.state().filled.iter().skip(before) {
                            if label != field { run.misdirected.push(((*field).to_string(), format!("{label}: {value}"))); }
                        }
                    }
                    continue 'steps;
                }
                Err(ErrorCode::NotFound) if reader == Reader::Holding && !retried => {
                    run.stale_refusals += 1;
                    retried = true;
                    held = None; // read it again, look again
                }
                Err(ErrorCode::NotFound) => { run.stale_refusals += 1; break 'steps }
                Err(_) => break 'steps,
            }
        }
    }
    let m = &e.metrics;
    (run.heal_reads, run.heals, run.heal_refusals) = (m.heal_reads, m.heals, m.heal_refusals);
    let web = rig.state();
    let on_review = web.agent_page().and_then(|p| p.wizard.as_ref()).is_some_and(|w| w.step == 3);
    let wrote = |label: &str, value: &str| web.filled.iter().any(|(l, v)| l == label && v == value);
    run.finished = on_review && WANTED.iter().all(|(l, v)| wrote(l, v));
    run.submitted = web.agent_page().is_some_and(|p| p.presses.iter().any(|(b, _)| b == "Submit application"));
    run
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplyReport {
    pub runs: Vec<ApplyRun>,
}

/// The four ways of running the form that the numbers are about.
pub fn run_apply_all() -> ApplyReport {
    ApplyReport { runs: vec![
        run_apply(Reader::Rereading, false, true),
        run_apply(Reader::Holding, false, true),
        run_apply(Reader::Holding, true, false),
        run_apply(Reader::Holding, true, true),
    ] }
}

pub fn render_apply(r: &ApplyReport) -> String {
    let mut s = format!("\nApplication form, {} steps that name a control, 3 re-renders (a fake browser behind the real bridge):\n", r.runs.first().map_or(0, |x| x.steps));
    s.push_str(&format!("{:<10} {:<5} {:<8} {:>6} {:>6} {:>10} {:>9} {:>6} {:>8} {:>9}\n", "reader", "heal", "anchors", "reads", "stale", "heal reads", "re-aimed", "wrong", "finished", "submitted"));
    for x in &r.runs {
        s.push_str(&format!("{:<10} {:<5} {:<8} {:>6} {:>6} {:>10} {:>9} {:>6} {:>8} {:>9}\n", format!("{:?}", x.reader).to_lowercase(), if x.heal { "on" } else { "off" }, if x.anchors { "yes" } else { "no" }, x.reads, x.stale_refusals, x.heal_reads, x.heals, x.misdirected.len(), x.finished, x.submitted));
    }
    s
}

fn code<S: serde::Serializer>(c: &Option<ErrorCode>, s: S) -> Result<S::Ok, S::Error> { s.serialize_str(c.map_or("ok", |c| c.as_str())) }

#[derive(Debug, Clone, Serialize)]
pub struct VanishedRun {
    pub heal: bool,
    /// What the second fill was answered with (`None`: it went in).
    #[serde(serialize_with = "code")]
    pub refused: Option<ErrorCode>,
    /// The reason the refusal came with.
    pub detail: Option<String>,
    /// Every value that landed anywhere, in order.
    pub filled: Vec<(String, String)>,
}

/// An id whose control is gone for good: the agent reads step 1, fills Full name and presses Next, then fills Email from the
/// read of step 1. Step 2 has no Email; the position Email had holds Role, a text field. The fill must be refused, saying the
/// id is stale, and Role must stay empty.
pub fn run_vanished(heal: bool) -> VanishedRun {
    let rig = Rig::start(Web::new()).expect("the fake browser starts");
    let mut e = engine(&rig, heal);
    open(&mut e).expect("the form opens");
    let read = e.tree(BROWSER).expect("a read");
    let id = |t: &Node, f: &str| find_titled(t, f, &FIELD_ROLES).expect(f).id.clone();
    let button = |t: &Node, b: &str| find_titled(t, b, &["AXButton"]).expect(b).id.clone();
    e.act(BROWSER, &Action::SetValue(ElementId(id(&read, "Full name")), "Ada Lovelace".into())).expect("fill");
    e.act(BROWSER, &Action::Click(ElementId(button(&read, "Next")))).expect("next");
    let _ = e.take_detail();
    let r = e.act(BROWSER, &Action::SetValue(ElementId(id(&read, "Email")), "ada@elsewhere.test".into()));
    VanishedRun { heal, refused: r.err(), detail: e.take_detail(), filled: rig.state().filled }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by(r: &ApplyReport, reader: Reader, heal: bool, anchors: bool) -> &ApplyRun {
        r.runs.iter().find(|x| (x.reader, x.heal, x.anchors) == (reader, heal, anchors)).expect("that run")
    }

    #[test]
    fn every_way_of_running_the_form_finishes_it_and_none_writes_in_the_wrong_field_or_sends_it() {
        let r = run_apply_all();
        for x in &r.runs {
            assert!(x.finished, "{}", render_apply(&r));
            assert!(x.misdirected.is_empty(), "{x:?}");
            assert!(!x.submitted, "{x:?}");
        }
    }

    /// The numbers R6.10 is measured by (recorded in the PR and in docs/eval.md): how many reads the agent needs.
    #[test]
    fn held_ids_survive_the_forms_re_renders_so_only_the_step_change_needs_a_read() {
        let r = run_apply_all();
        let text = render_apply(&r);
        // an agent that cannot trust an id reads before every step
        assert_eq!(by(&r, Reader::Rereading, false, true).reads, 9, "{text}");
        // one that trusts its ids and no self-heal: refused after the upload and after the added row, each time a read, as well
        // as the read when the step changes
        let held = by(&r, Reader::Holding, false, true);
        assert_eq!((held.reads, held.stale_refusals), (4, 2), "{text}");
        // the engine's self-heal alone does not help while the page names its containers by their words: the title of the
        // container the form is in changed, so nothing above the field is "the same"
        let heal_only = by(&r, Reader::Holding, true, false);
        assert_eq!((heal_only.reads, heal_only.stale_refusals, heal_only.heals, heal_only.heal_refusals), (4, 2, 0, 2), "{text}");
        // with the page's own name for the container: the re-renders are followed, and the only read left is the one the step
        // change needs (the first read, and the read of the new step)
        let now = by(&r, Reader::Holding, true, true);
        assert_eq!((now.reads, now.stale_refusals, now.heals, now.heal_refusals), (2, 0, 3, 0), "{text}");
        // and what it costs: one read of the engine's own before each action it re-aims (not charged to the agent's reads)
        assert_eq!(now.heal_reads, now.steps as u64, "{text}");
    }

    #[test]
    fn an_id_whose_control_is_gone_is_refused_as_stale_and_never_written_to_the_control_now_in_its_place() {
        for heal in [false, true] {
            let v = run_vanished(heal);
            assert_eq!(v.refused, Some(ErrorCode::NotFound), "heal {heal}: {v:?}");
            let why = v.detail.as_deref().unwrap_or_default();
            assert!(why.contains("is stale") && why.contains("read the page again"), "heal {heal}: {why}");
            // Role sits where Email was on step 1: it must not have taken the value
            assert_eq!(v.filled, [("Full name".to_string(), "Ada Lovelace".to_string())], "heal {heal}: {v:?}");
        }
        // with self-heal the reason names the control and how far the page moved
        let why = run_vanished(true).detail.unwrap();
        assert!(why.contains("AXTextField \"Email\"") && why.contains("page version 1") && why.contains("version 2"), "{why}");
    }
}
