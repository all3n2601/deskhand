//! Golden `Metrics.platform_calls` guards for large lists on Linux and Windows (R0.5, R2.11, R5.3).
//!
//! Extends the `FakePlatform` golden bounds in `crates/mcp/tests/size_guards.rs` by driving the real
//! Linux (`AtspiPlatform`) and Windows (`UiaPlatform`) tree walkers through `Engine` on 300-, 1,000-,
//! and 5,000-row lists with a header and 10 visible rows. Every read must stay under a constant upper
//! bound (sub-linear in row count), preserve the visible-rows + header folding rule, and keep
//! `Metrics.platform_calls` equal to the mock backend's actual call count.
use deskhand_core::{Action, Bounds, CallCounter, Engine, ErrorCode, Node, Outcome, Platform, Policy, VISIBLE_ROWS_NOTE};
use deskhand_platform_linux::model::{mock as lmock, AtspiPlatform};
use deskhand_platform_linux::roles::{STATE_ACTIVE, STATE_SHOWING};
use deskhand_platform_windows::model::{mock as wmock, UiaPlatform};
use deskhand_platform_windows::roles as wroles;
use std::sync::Arc;

const SIZES: [usize; 3] = [300, 1_000, 5_000];
const VISIBLE: usize = 10;

/// Linux cached read of a long list with 10 visible rows + 1 header + app/window/scroll-pane/list:
/// 3 discovery/cache calls (`applications`, `name`, `cache_items`) + 1 `window_extents` probe on the
/// window at (0,0) + 14 `bounds` calls (window, scroll pane, list, header, 10 visible rows) = 18 calls
/// at every N (300 / 1,000 / 5,000).
const LINUX_LARGE_LIST_CALLS_MAX: u64 = 20;

/// Windows cached read of a long list: 1 `FindAllBuildCache` + 1 `BuildUpdatedCache` = 2 calls at every N.
const WINDOWS_LARGE_LIST_CALLS_MAX: u64 = 5;

fn linux_list(total: usize, visible_start: usize) -> lmock::Mock {
    let mut kids = Vec::with_capacity(total + 1);
    let mut items = vec![
        lmock::Item {
            name: "BigList".into(),
            role: "application".into(),
            ifaces: vec!["Accessible".into()],
            children: vec![1],
            ..Default::default()
        },
        lmock::Item {
            name: "Win".into(),
            role: "frame".into(),
            states: lmock::bits(&[STATE_SHOWING, STATE_ACTIVE]),
            ifaces: vec!["Accessible".into(), "Component".into()],
            extents: Some(Bounds::new(0, 0, 800, 600)),
            children: vec![2],
            ..Default::default()
        },
        lmock::Item {
            name: "Pane".into(),
            role: "scroll pane".into(),
            states: lmock::bits(&[STATE_SHOWING, STATE_ACTIVE]),
            ifaces: vec!["Accessible".into(), "Component".into()],
            extents: Some(Bounds::new(0, 100, 400, 200)),
            children: vec![3],
            ..Default::default()
        },
        lmock::Item {
            name: "Items".into(),
            role: "list box".into(),
            states: lmock::bits(&[STATE_SHOWING, STATE_ACTIVE]),
            ifaces: vec!["Accessible".into(), "Component".into()],
            extents: Some(Bounds::new(0, 100, 400, (total as i32) * 20)),
            children: vec![],
            ..Default::default()
        },
        lmock::Item {
            name: "Header".into(),
            role: "header".into(),
            states: lmock::bits(&[STATE_ACTIVE]),
            ifaces: vec!["Accessible".into(), "Component".into()],
            extents: Some(Bounds::new(0, -40, 400, 20)),
            ..Default::default()
        },
    ];
    kids.push(4);
    for i in 0..total {
        let in_view = i >= visible_start && i < visible_start + VISIBLE;
        let idx = items.len();
        items.push(lmock::Item {
            name: format!("Row {i}"),
            role: "list item".into(),
            states: if in_view { lmock::bits(&[STATE_SHOWING, STATE_ACTIVE]) } else { lmock::bits(&[STATE_ACTIVE]) },
            ifaces: vec!["Accessible".into(), "Component".into()],
            extents: Some(Bounds::new(0, if in_view { 100 + ((i - visible_start) as i32) * 20 } else { 2000 }, 400, 20)),
            ..Default::default()
        });
        kids.push(idx);
    }
    items[3].children = kids;
    lmock::Mock::new(items, vec![0])
}

fn windows_list(total: usize, visible_start: usize) -> wmock::Mock {
    let mut kids = Vec::with_capacity(total + 1);
    let mut items = vec![
        wmock::Item { name: "Win".into(), control: wroles::WINDOW, rect: Some(Bounds::new(0, 0, 800, 600)), children: vec![1], ..Default::default() },
        wmock::Item { name: "Pane".into(), control: wroles::PANE, rect: Some(Bounds::new(0, 100, 400, 200)), children: vec![2], ..Default::default() },
        wmock::Item { name: "Items".into(), control: wroles::LIST, rect: Some(Bounds::new(0, 100, 400, (total as i32) * 20)), ..Default::default() },
        wmock::Item { name: "Header".into(), control: wroles::HEADER, offscreen: Some(true), rect: Some(Bounds::new(0, -40, 400, 20)), ..Default::default() },
    ];
    kids.push(3);
    for i in 0..total {
        let in_view = i >= visible_start && i < visible_start + VISIBLE;
        let idx = items.len();
        items.push(wmock::Item {
            name: format!("Row {i}"),
            control: wroles::LIST_ITEM,
            offscreen: Some(!in_view),
            rect: Some(Bounds::new(0, if in_view { 100 + ((i - visible_start) as i32) * 20 } else { 2000 }, 400, 20)),
            ..Default::default()
        });
        kids.push(idx);
    }
    items[2].children = kids;
    wmock::Mock::new(items, vec![("BigList".into(), vec![0])])
}

#[test]
fn linux_large_list_platform_calls_are_bounded_and_flat() {
    let mut counts = Vec::new();
    let mut engine_totals = Vec::new();
    for n in SIZES {
        // Direct backend check: Platform::platform_calls equals the mock's exact AT-SPI call count.
        let direct = AtspiPlatform::new(linux_list(n, 0));
        let _ = direct.tree_view("BigList", false).unwrap();
        let direct_calls = direct.platform_calls().unwrap();
        assert_eq!(direct_calls, direct.a11y.calls() as u64, "platform_calls matches mock AT-SPI read calls at n={n}");

        // Engine check: Metrics.platform_calls reports the exact read count and stays under the golden bound.
        // (`Engine` also calls `Platform::aliases` for policy/taint checks outside `read()`, which adds a
        // constant number of app-root lookups independent of row count.)
        let platform = AtspiPlatform::new(linux_list(n, 0));
        let mock = Arc::clone(&platform.a11y);
        let mut engine = Engine::new(platform, Policy::deny(vec![]));
        let tree = engine.tree_view("BigList", false).unwrap();
        let calls = engine.metrics_now().platform_calls;
        assert_eq!(calls, direct_calls, "Engine Metrics.platform_calls matches direct read calls at n={n}");
        assert!(calls <= LINUX_LARGE_LIST_CALLS_MAX, "n={n}: {calls} calls exceeds golden bound {LINUX_LARGE_LIST_CALLS_MAX}");
        let list = tree.find("AXList", Some("Items")).unwrap();
        assert_eq!((list.children.len(), list.collapsed), (VISIBLE + 1, n - VISIBLE));
        assert_eq!(list.note.as_deref(), Some(VISIBLE_ROWS_NOTE));
        counts.push(calls);
        engine_totals.push(mock.calls() as u64);
    }
    assert_eq!(counts[0], counts[1], "calls grew from 300 to 1,000 rows: {counts:?}");
    assert_eq!(counts[1], counts[2], "calls grew from 1,000 to 5,000 rows: {counts:?}");
    assert_eq!(engine_totals[0], engine_totals[1], "total mock bus calls grew from 300 to 1,000 rows: {engine_totals:?}");
    assert_eq!(engine_totals[1], engine_totals[2], "total mock bus calls grew from 1,000 to 5,000 rows: {engine_totals:?}");
}

#[test]
fn windows_large_list_platform_calls_are_bounded_and_flat() {
    let mut counts = Vec::new();
    for n in SIZES {
        let platform = UiaPlatform::new(windows_list(n, 0));
        let mock = Arc::clone(&platform.uia);
        let mut engine = Engine::new(platform, Policy::deny(vec![]));
        let tree = engine.tree_view("BigList", false).unwrap();
        let calls = engine.metrics_now().platform_calls;
        assert_eq!(calls, mock.calls() as u64, "Metrics.platform_calls matches mock UIA calls at n={n}");
        assert!(calls <= WINDOWS_LARGE_LIST_CALLS_MAX, "n={n}: {calls} calls exceeds golden bound {WINDOWS_LARGE_LIST_CALLS_MAX}");
        let list = tree.find("AXList", Some("Items")).unwrap();
        assert_eq!((list.children.len(), list.collapsed), (VISIBLE + 1, n - VISIBLE));
        assert_eq!(list.note.as_deref(), Some(VISIBLE_ROWS_NOTE));
        counts.push(calls);
    }
    assert_eq!(counts[0], counts[1], "calls grew from 300 to 1,000 rows: {counts:?}");
    assert_eq!(counts[1], counts[2], "calls grew from 1,000 to 5,000 rows: {counts:?}");
}

#[test]
fn a_linear_per_row_regression_trips_the_large_list_bounds() {
    struct Leaky<P> {
        inner: P,
        extra: Arc<CallCounter>,
        rows: u64,
    }
    impl<P: Platform> Platform for Leaky<P> {
        fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
            self.extra.add(self.rows);
            self.inner.tree(app)
        }
        fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
            self.extra.add(self.rows);
            self.inner.tree_view(app, menus)
        }
        fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { self.inner.act(app, action) }
        fn platform_calls(&self) -> Option<u64> {
            Some(self.inner.platform_calls().unwrap_or(0) + self.extra.count())
        }
    }
    let mut le = Engine::new(Leaky { inner: AtspiPlatform::new(linux_list(300, 0)), extra: CallCounter::new(), rows: 300 }, Policy::deny(vec![]));
    let _ = le.tree_view("BigList", false).unwrap();
    assert!(le.metrics_now().platform_calls > LINUX_LARGE_LIST_CALLS_MAX);

    let mut we = Engine::new(Leaky { inner: UiaPlatform::new(windows_list(300, 0)), extra: CallCounter::new(), rows: 300 }, Policy::deny(vec![]));
    let _ = we.tree_view("BigList", false).unwrap();
    assert!(we.metrics_now().platform_calls > WINDOWS_LARGE_LIST_CALLS_MAX);
}
