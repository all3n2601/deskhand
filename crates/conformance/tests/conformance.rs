//! Runs every scenario against every backend, one test each so a failure names both. Add a backend by
//! adding a line to `suite!` (see docs/conformance.md).
use deskhand_conformance::rigs::{Fake, Linux, LinuxX11, Windows};
use deskhand_conformance::{report, scenarios, Backend};

macro_rules! suite {
    ($($scenario:ident),+ $(,)?) => {
        /// The scenarios the tests below cover; `every_scenario_is_run` checks it against `ALL`.
        const LISTED: &[&str] = &[$(stringify!($scenario)),+];

        macro_rules! per_backend {
            ($module:ident, $backend:expr) => {
                mod $module {
                    use super::*;
                    $(
                        #[test]
                        fn $scenario() {
                            let b = $backend;
                            if let Err(why) = scenarios::$scenario(&b) {
                                panic!("{} on {}: {why}", stringify!($scenario), b.name());
                            }
                        }
                    )+
                }
            };
        }
    };
}

suite!(
    read_tree_has_a_root_app_node,
    ids_resolve_to_what_was_read,
    press_a_button,
    press_toggles_a_checkbox,
    append_text,
    set_value,
    input_beyond_the_tree,
    keys_are_safe_to_send,
    launch_and_activate,
    writes_that_do_not_stick_fail_verification,
    secure_fields_are_never_read_or_written,
    stale_ids_self_heal,
    policy_deny_blocks_reads_and_actions,
    compact_view_hides_closed_menus,
    dialog_scoping,
    bounds_and_offscreen_pruning,
    find_works_over_the_tree,
    errors_use_the_documented_codes,
    apps_diagnostics_and_metrics,
    a_late_front_steal_is_seen_and_handled_by_the_focus_watch,
    window_management, // wave3/windows
    ocr,
    window_raise_follows_the_foreground_rule,
    window_ids_match_the_tree, // R7.6
);

per_backend!(fake, Fake);
per_backend!(linux, Linux);
per_backend!(linux_x11, LinuxX11);
per_backend!(windows, Windows);

#[test]
fn every_scenario_is_run() {
    let all: Vec<&str> = scenarios::ALL.iter().map(|s| s.name).collect();
    assert_eq!(all, LISTED, "scenarios::ALL and the suite! list in this file must name the same scenarios in the same order");
}

/// The results table of docs/conformance.md: `cargo test -p deskhand-conformance results_table -- --nocapture`.
#[test]
fn results_table() {
    let table = report(&[&Fake, &Linux, &LinuxX11, &Windows]);
    println!("{table}");
    assert!(!table.contains("FAIL"), "{table}");
}

/// Wayland has no way to list or move other apps' windows: `unsupported`, and the answer says why (not just the code), for the
/// listing as well as for a change.
#[test]
fn wayland_says_why_window_management_is_unsupported() {
    use deskhand_core::{Action, Capability, ErrorCode, WindowOp};
    let mut s = Linux.subject(Default::default());
    assert_eq!(s.capability(&Capability::Windows { app: deskhand_conformance::APP.into() }).unwrap_err(), ErrorCode::Unsupported);
    let why = s.error_detail().unwrap_or_default();
    assert!(why.contains("Wayland") && why.contains("list_windows and manage_window"), "{why:?}");
    let a = Action::Window { id: "0".into(), title: None, op: WindowOp::Move { x: 1, y: 1 } };
    assert_eq!(s.act(deskhand_conformance::APP, &a).unwrap_err(), ErrorCode::Unsupported);
    let why = s.error_detail().unwrap_or_default();
    assert!(why.contains("Wayland") && why.contains("on purpose"), "{why:?}");
    // an X11 session does not blame Wayland for anything
    let mut s = LinuxX11.subject(Default::default());
    assert!(s.capability(&Capability::Windows { app: deskhand_conformance::APP.into() }).is_ok());
}
