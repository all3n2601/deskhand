//! `FakePlatform`: the engine's own in-memory backend. It stands for macOS in the sense that it models
//! sheets and verified toggles; it does not prune by geometry or know passwords.
use super::{engine, Rig};
use crate::{Backend, Caps, Ocr, Opts, Subject, APP};
use deskhand_core::{Bounds, FakePlatform, Node};

pub struct Fake;

fn node(role: &str, title: &str) -> Node { Node::new("", role).with_title(title) }
fn at(mut n: Node, x: i32, y: i32, w: i32, h: i32) -> Node { n.bounds = Some(Bounds::new(x, y, w, h)); n }

fn fixture() -> Node {
    let main = at(node("AXWindow", "Main"), 0, 0, 800, 600).with_children(vec![
        node("AXButton", "Save"),
        node("AXCheckBox", "Enable").with_value("false"),
        node("AXTextField", "Name").with_value(""),
        node("AXTextArea", "Notes").with_value("héllo"),
        node("AXStaticText", "Status"),
        node("AXMenuBar", "").with_children(vec![
            node("AXMenuItem", "File").with_children(vec![node("AXMenu", "").with_children(vec![node("AXMenuItem", "Open")])]),
        ]),
        at(node("AXScrollArea", "Files"), 0, 100, 400, 200).with_children(vec![
            at(node("AXStaticText", "Row visible"), 10, 110, 100, 20),
            at(node("AXStaticText", "Row scrolled away"), 10, 900, 100, 20),
        ]),
    ]);
    let mut t = node("AXApplication", APP).with_children(vec![main]);
    t.assign_ids();
    t
}

impl Backend for Fake {
    fn name(&self) -> &'static str { "fake" }

    fn caps(&self) -> Caps {
        Caps {
            checkbox_state: true,
            press_verified: true,
            refuses_inert_press: false,
            append_text: true,
            set_value: true,
            type_text: true,
            key: true,
            perform: true,
            key_needs_front: false,
            system_chords_refused: false,
            launch: true,
            activate: true,
            secure_fields: false,
            bounds: true,
            offscreen_pruning: false,
            dialog_scoping: true,
            window_management: true, // wave3/windows: the fake keeps windows of its own
            window_fullscreen: true,
            window_raise_needs_front: false, // like macOS: a raise stays inside the app
            focus_watch: false, // it replays scripted focus events; there is no front to watch
            ocr: Ocr::Unsupported, // the engine's pixel provider is the backend's to supply, and the fake has none
        }
    }

    fn subject(&self, opts: Opts) -> Box<dyn Subject> {
        let mut p = FakePlatform::with_tree(APP, fixture());
        p.corrupt_writes = opts.lossy_writes;
        Rig::boxed(
            engine(p, &opts),
            |p| p.edit_tree(|t| {
                t.children[0].children.insert(0, node("AXStaticText", "Banner"));
                t.assign_ids();
            }),
            |p| p.edit_tree(|t| {
                t.children[0].children.push(node("AXSheet", "Confirm").with_children(vec![node("AXButton", "OK")]));
                t.assign_ids();
            }),
            |p| p.set_frontmost("Terminal"),
        )
    }
}
