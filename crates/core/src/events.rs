use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    WindowCreated,
    FocusChanged,
    ValueChanged,
    TitleChanged,
    ElementDestroyed,
    /// The subscriber fell behind and `dropped` events were discarded. Never filtered out.
    Overflow,
}

/// Something that changed in an app. `id` is the element's tree id when the
/// backend could work it out; `value` is a tail snippet, never the whole text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub app: String,
    pub kind: EventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<u64>,
    /// The element is a password or secure field, whatever it is labelled (macOS `AXSecureTextField` subrole, AT-SPI
    /// `password text`, UI Automation `IsPassword`). Its `value` is never reported; a recorder must leave it out (R7.9).
    #[serde(default, skip_serializing_if = "is_false")]
    pub secure: bool,
}

fn is_false(b: &bool) -> bool { !*b }

impl Event {
    pub fn new(app: &str, kind: EventKind) -> Self {
        Self { app: app.into(), kind, id: None, role: None, title: None, value: None, dropped: None, secure: false }
    }
    pub fn with_id(mut self, id: impl Into<String>) -> Self { self.id = Some(id.into()); self }
    pub fn with_role(mut self, r: impl Into<String>) -> Self { self.role = Some(r.into()); self }
    pub fn with_title(mut self, t: impl Into<String>) -> Self { self.title = Some(t.into()); self }
    pub fn with_value(mut self, v: impl Into<String>) -> Self { self.value = Some(v.into()); self }
    /// Mark the element as a password or secure field (see [`Event::secure`]).
    pub fn with_secure(mut self, secure: bool) -> Self { self.secure = secure; self }
}

/// Where a backend delivers events. Called from the backend's own thread, so it
/// must be quick and must not block.
pub type EventSink = Arc<dyn Fn(Event) + Send + Sync>;

/// Keeps a subscription alive; dropping it unsubscribes.
pub struct Subscription(Option<Box<dyn FnOnce() + Send>>);

impl Subscription {
    pub fn new(cancel: impl FnOnce() + Send + 'static) -> Self { Self(Some(Box::new(cancel))) }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(c) = self.0.take() { c() }
    }
}

/// Bounded queue with explicit overflow. When full, new items are dropped and a
/// gap marker is left exactly where the loss happened, so the consumer sees
/// `Item::Overflow(n)` in order and loss is never silent. Markers coalesce and
/// are not counted against the capacity, so memory stays under 2 x cap + 1.
pub struct EventQueue<T> {
    inner: Mutex<Inner<T>>,
    cv: Condvar,
    cap: usize,
}

enum Slot<T> {
    Event(T),
    Gap(u64),
}

struct Inner<T> {
    items: VecDeque<Slot<T>>,
    /// Number of `Slot::Event`s in `items`.
    events: usize,
    closed: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Item<T> {
    Event(T),
    /// `n` items were dropped here because the queue was full.
    Overflow(u64),
}

impl<T> EventQueue<T> {
    pub fn new(cap: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner { items: VecDeque::new(), events: 0, closed: false }),
            cv: Condvar::new(),
            cap,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner<T>> { self.inner.lock().unwrap_or_else(|p| p.into_inner()) }

    /// Never blocks. Returns false if the item was dropped.
    pub fn push(&self, item: T) -> bool {
        let mut g = self.lock();
        if g.closed { return false; }
        let kept = g.events < self.cap;
        if kept {
            g.items.push_back(Slot::Event(item));
            g.events += 1;
        } else if let Some(Slot::Gap(n)) = g.items.back_mut() {
            *n += 1;
        } else {
            g.items.push_back(Slot::Gap(1));
        }
        drop(g);
        self.cv.notify_one();
        kept
    }

    /// Wait up to `timeout` for something. `None` on timeout or once closed and drained.
    pub fn pop(&self, timeout: Duration) -> Option<Item<T>> {
        let mut g = self.lock();
        loop {
            match g.items.pop_front() {
                Some(Slot::Event(i)) => { g.events -= 1; return Some(Item::Event(i)); }
                Some(Slot::Gap(n)) => return Some(Item::Overflow(n)),
                None => {}
            }
            if g.closed { return None; }
            let (ng, res) = self.cv.wait_timeout(g, timeout).unwrap_or_else(|p| p.into_inner());
            g = ng;
            if res.timed_out() && g.items.is_empty() { return None; }
        }
    }

    pub fn close(&self) {
        self.lock().closed = true;
        self.cv.notify_all();
    }

    pub fn is_closed(&self) -> bool { self.lock().closed }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Duration = Duration::from_millis(20);

    #[test]
    fn delivers_in_order() {
        let q = EventQueue::new(8);
        for i in 0..5 { assert!(q.push(i)); }
        for i in 0..5 { assert_eq!(q.pop(T), Some(Item::Event(i))); }
        assert_eq!(q.pop(T), None);
    }

    #[test]
    fn overflow_is_reported_not_silent() {
        let q = EventQueue::new(3);
        for i in 0..10 { q.push(i); }
        let got: Vec<_> = std::iter::from_fn(|| q.pop(T)).collect();
        // 3 kept in order, then the marker at the exact point of loss
        assert_eq!(got, vec![Item::Event(0), Item::Event(1), Item::Event(2), Item::Overflow(7)]);
        assert!(q.push(99));
        assert_eq!(q.pop(T), Some(Item::Event(99)));
    }

    #[test]
    fn the_gap_marker_sits_where_the_loss_happened() {
        let q = EventQueue::new(2);
        for i in 0..4 { q.push(i); } // 0,1 kept; 2,3 dropped
        assert_eq!(q.pop(T), Some(Item::Event(0))); // makes room
        assert!(q.push(10)); // lands after the gap
        let got: Vec<_> = std::iter::from_fn(|| q.pop(T)).collect();
        assert_eq!(got, vec![Item::Event(1), Item::Overflow(2), Item::Event(10)]);
    }

    #[test]
    fn memory_stays_bounded_under_sustained_overload() {
        let q = EventQueue::new(4);
        for i in 0..100_000 { q.push(i); }
        let got: Vec<_> = std::iter::from_fn(|| q.pop(T)).collect();
        assert_eq!(got.len(), 5); // 4 events + 1 coalesced marker
        assert_eq!(got[4], Item::Overflow(99_996));
    }

    #[test]
    fn a_burst_within_capacity_loses_nothing() {
        let q = EventQueue::new(1000);
        for i in 0..1000 { assert!(q.push(i)); }
        let got: Vec<_> = std::iter::from_fn(|| q.pop(T)).collect();
        assert_eq!(got.len(), 1000);
        assert!(got.iter().all(|i| matches!(i, Item::Event(_))));
    }

    #[test]
    fn close_wakes_a_waiter_and_stops_pushes() {
        let q = EventQueue::<u32>::new(4);
        let q2 = Arc::clone(&q);
        let h = std::thread::spawn(move || q2.pop(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(30));
        q.close();
        assert_eq!(h.join().unwrap(), None);
        assert!(!q.push(1));
    }

    #[test]
    fn cross_thread_wakeup() {
        let q = EventQueue::new(4);
        let q2 = Arc::clone(&q);
        let h = std::thread::spawn(move || q2.pop(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(30));
        q.push(7);
        assert_eq!(h.join().unwrap(), Some(Item::Event(7)));
    }

    #[test]
    fn subscription_cancels_on_drop() {
        let hit = Arc::new(Mutex::new(0));
        let h = Arc::clone(&hit);
        let s = Subscription::new(move || *h.lock().unwrap() += 1);
        assert_eq!(*hit.lock().unwrap(), 0);
        drop(s);
        assert_eq!(*hit.lock().unwrap(), 1);
    }

    #[test]
    fn event_json_is_compact() {
        let e = Event::new("TextEdit", EventKind::ValueChanged).with_id("0.1").with_value("hi");
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"app":"TextEdit","kind":"value_changed","id":"0.1","value":"hi"}"#
        );
    }
}
