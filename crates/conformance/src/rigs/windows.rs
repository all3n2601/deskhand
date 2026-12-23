//! The Windows model over its UI Automation mock.
use super::{engine, Rig};
use crate::{Backend, Caps, Ocr, Opts, Subject, APP};
use deskhand_core::Bounds;
use deskhand_platform_windows::model::mock::{Item, Mock};
use deskhand_platform_windows::model::UiaPlatform;
use deskhand_platform_windows::roles::{BUTTON, CHECKBOX, EDIT, MENU, MENU_BAR, MENU_ITEM, PANE, TEXT, WINDOW};

pub struct Windows;

fn item(name: &str, control: u32, kids: &[usize]) -> Item {
    Item { name: name.into(), control, children: kids.to_vec(), ..Item::default() }
}
fn at(mut it: Item, x: i32, y: i32, w: i32, h: i32) -> Item { it.rect = Some(Bounds::new(x, y, w, h)); it }
fn field(mut it: Item, value: &str) -> Item { it.can_value = true; it.focusable = true; it.value = Some(value.into()); it }
fn invokable(mut it: Item) -> Item { it.can_invoke = true; it }

fn fixture(lossy: bool, ocr_language: bool) -> UiaPlatform<Mock> {
    let items = vec![
        at(item("Main", WINDOW, &[1, 2, 3, 4, 5, 6, 7, 11]), 0, 0, 800, 600),                          // 0
        invokable(item("Save", BUTTON, &[])),                                                          // 1
        invokable(item("Enable", CHECKBOX, &[])),                                                      // 2
        field(item("Name", EDIT, &[]), ""),                                                            // 3
        Item { multiline: true, ..field(item("Notes", EDIT, &[]), "héllo") },                          // 4
        Item { password: true, ..field(item("Password", EDIT, &[]), "s3cret") },                       // 5
        item("Status", TEXT, &[]),                                                                     // 6
        item("", MENU_BAR, &[8]),                                                                      // 7
        item("File", MENU_ITEM, &[9]),                                                                 // 8
        item("", MENU, &[10]),                                                                         // 9
        item("Open", MENU_ITEM, &[]),                                                                  // 10
        at(item("Files", PANE, &[12, 13]), 0, 100, 400, 200),                                          // 11
        at(item("Row visible", TEXT, &[]), 10, 110, 100, 20),                                          // 12
        at(item("Row scrolled away", TEXT, &[]), 10, 900, 100, 20),                                    // 13
    ];
    let mut m = Mock::new(items, vec![(APP.into(), vec![0])]);
    m.swallow_sets = lossy;
    m.no_ocr_language = !ocr_language;
    // the fixture is the foreground app with its Name field focused, and the person is away from the keyboard
    *m.foreground.lock().unwrap() = Some(APP.into());
    *m.focus.lock().unwrap() = Some(3);
    // each app has a window of its own to hand the front back to (R5.2)
    m.windows_by_app.lock().unwrap().extend([(APP.to_string(), 1), ("Other".to_string(), 2)]);
    UiaPlatform::new(m)
}

impl Backend for Windows {
    fn name(&self) -> &'static str { "windows" }

    fn caps(&self) -> Caps {
        Caps {
            checkbox_state: false,
            press_verified: false,
            refuses_inert_press: true,
            append_text: true,
            set_value: true,
            type_text: true,
            key: true,
            perform: true,
            key_needs_front: true,
            system_chords_refused: true,
            launch: true,
            activate: true,
            secure_fields: true,
            bounds: true,
            offscreen_pruning: true,
            dialog_scoping: true, // R2.2: WindowPattern.IsModal narrows the compact read to the dialog
            window_management: true, // R3.6: the window patterns over the mock
            window_fullscreen: false, // Windows has no operating-system full screen
            window_raise_needs_front: true, // a raise is SetWindowPos in the z-order of every app's windows
            focus_watch: true,
            ocr: Ocr::Reads, // Windows.Media.Ocr over a PrintWindow picture; the mock hands canned boxes
        }
    }

    fn subject(&self, opts: Opts) -> Box<dyn Subject> {
        Rig::boxed_with_screen(
            engine(fixture(opts.lossy_writes, !opts.ocr_engine_missing), &opts),
            |p| {
                let mut items = p.uia.items.lock().unwrap();
                items.push(item("Banner", TEXT, &[]));
                let new = items.len() - 1;
                items[0].children.insert(0, new);
            },
            |p| {
                let mut items = p.uia.items.lock().unwrap();
                items.push(invokable(item("OK", BUTTON, &[])));
                let ok = items.len() - 1;
                // a modal window owned by the main window: UI Automation lists it below its owner, with WindowPattern.IsModal (R2.2)
                items.push(Item { modal: true, ..item("Confirm", WINDOW, &[ok]) });
                let dialog = items.len() - 1;
                items[0].children.push(dialog);
            },
            |p| *p.uia.foreground.lock().unwrap() = Some("Other".into()),
            // the fixture comes to the front by itself after a while; the person's keyboard may have been touched in that moment
            |p, after_ms, by_person| {
                let m = std::sync::Arc::clone(&p.uia);
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(after_ms));
                    if by_person { *m.idle.lock().unwrap() = Some(0.03); }
                    *m.foreground.lock().unwrap() = Some(APP.into());
                });
                true
            },
            // what the OCR engine finds in the window
            |p, words| *p.uia.screen.lock().unwrap() = words.iter().map(|(t, c, x, y, w, h)| ((*t).to_string(), *c, *x, *y, *w, *h)).collect(),
        )
    }
}
