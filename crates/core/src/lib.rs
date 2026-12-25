//! deskhand-core: platform-neutral types and the engine. No OS calls.
mod api;
mod batch;
pub mod approvals;
#[cfg(test)]
mod activity_tests;
#[cfg(test)]
mod approval_tests;
#[cfg(test)]
mod foreground_tests;
#[cfg(test)]
mod capability_tests;
mod capability;
mod audit;
mod browser;
mod budget;
mod clip;
mod clock;
mod delta;
mod diag;
mod condition;
mod engine;
pub mod enumcache;
mod error;
mod events;
mod fake;
mod fingerprint;
mod focus;
mod focus_monitor;
mod hub;
mod input;
mod keys;
mod lanes;
pub mod lockhold;
pub mod pixels;
#[cfg(test)]
mod live_tests;
pub mod menu;
mod metrics;
pub mod observability;
pub mod ocr;
#[cfg(test)]
mod ocr_tests;
mod outcome;
mod plan;
mod pointer;
mod refs;
mod policy;
pub mod caps;
mod policy_reload;
pub mod protect;
mod risky;
mod settle;
#[cfg(test)]
mod split_tests;
pub mod sha256;
pub mod resource;
pub mod sites;
mod stop;
// ---- r4.5 secrets ----
mod secrets;
// ---- end r4.5 secrets ----
mod tree;
mod undo;
mod views;
// ---- wave3/windows: window management (R3.6) ----
pub mod window;
#[cfg(test)]
mod window_tests;
#[cfg(test)]
mod window_lease_tests;
// ---- end wave3/windows ----
// ---- zoom and quit_app (R2.5, R3.5) ----
pub mod apps;
pub mod quit;
pub mod zoom;
// ---- end zoom and quit_app ----
// ---- taint guard and shadow policy (wave 2) ----
mod fake_desktop;
mod guards;
mod shadow;
mod taint;
#[cfg(test)]
mod guard_tests;
#[cfg(test)]
mod page_heal_tests;
// ---- end taint guard and shadow policy ----
#[cfg(test)]
mod zoom_quit_tests;

pub use api::Api;
pub use batch::BatchSummary;
pub use approvals::{sanitize_untrusted, ApprovalEvent, ApprovalNotice, ApprovalState, ApprovalView, Approvals, DEFAULT_TTL_MS as DEFAULT_APPROVAL_TTL_MS};
pub use apps::{ambiguous_detail, check_app_entries, ambiguous_unaddressable_detail, from_processes, note_ambiguous, select_instance, split_instance, take_ambiguous, AppInfo, Proc};
pub use fake::FakeQuit;
pub use zoom::ZoomRect;
pub use clip::{clip_for_children, off_screen};
pub use audit::{build_chain_proof, clamp_field, csv_field, format_csv_row, parse_timestamp_ms, AuditRecord, AuditSink, ChainProof, ExportFilter, ExportFormat, ExportedLine, MemoryLog, NewEntry, CSV_HEADER, MAX_FIELD_BYTES};
pub use browser::{file_name_for_log, format_challenges_block, origin_for_log, BrowserOp, ChallengeConfidence, ChallengeInfo, ChallengeKind, ChallengeVisibility, CredentialField, CredentialOutcome, DialogInfo, DropdownOption, DropdownState, FormField, FrameInfo, FormOption, PageErrorEntry, SelectorState, TabInfo, TabOwner, CHALLENGE_GUIDANCE};
pub use budget::{Budgets, Refusal, SessionBudget, TokenBucket};
pub use delta::{diff, Gone, Moved, TreeDelta};
pub use diag::{append_note, attach_visible_rows_notes, empty_tree_note, is_empty_or_near_empty, looks_like_chromium_app, EmptyTreeCause, DIALOG_SCOPED_NOTE, VISIBLE_ROWS_NOTE};
pub use clock::{Clock, ManualClock, SystemClock};
pub use condition::{Cmp, Condition, Spec, Verdict, View};
pub use engine::{ActCall, ActJob, ActRan, ActStart, CapJob, CapRan, CapStart, DecideReads, Prefetch, Activity, ActivityHook, BroughtForward, Engine, PointerKind, ReadTicket};
pub use lanes::{LaneGuard, Lanes, FRONT_LANE};
pub use pixels::{PixelAnswer, PixelSource};
pub use lockhold::{hold, hold_noting_wait, HubHold, LockHold, LockHolds, HOLD_BOUNDS_US};
pub use enumcache::{CacheCounters, CacheStats};
pub use error::ErrorCode;
pub use events::{Event, EventKind, EventQueue, EventSink, Item, Subscription};
pub use fake::{FakeBus, FakeMenu, FakePlatform, FakeWindow};
pub use fingerprint::{defaults_for as app_defaults, lesson as app_lesson, Fingerprints, Lesson, Traits as AppTraits, MAX_HINT_CHARS};
pub use focus::{FocusCommand, FocusEvent, FocusWatch, GRACE as FOCUS_GRACE};
pub use focus_monitor::{FocusMonitor, FrontSource, SAMPLE as FOCUS_SAMPLE};
pub use hub::{element_in_window, target_of, ActLane, ActTurn, CapBegun, HubCapJob, PrefetchPlan, Granted, LeaseView, LeasedWindow, Target, DEFAULT_HOLD_MS, MAX_HOLD_MS, PERSON, TAKEN_BACK, act_shared, capability_shared, read_shared, apps_shared, subscribe_shared, plan_shared, AppsAnswer, reason_field as approval_reason_field, ActBegun, Fetched, Hub, HubActJob, ReadAnswer, ReadJob, ReadMode, ReadStart, StepSink, StepWho, DEFAULT_LEASE_MS, MAX_LEASE_MS, MAX_SESSIONS, MIN_LEASE_MS};
pub use metrics::{CallCounter, Metrics};
pub use observability::{action_tool_name, capability_tool_name, outcome_kind, ActionLatencySeries, LatencyHistogram, Telemetry, TelemetrySnapshot, LATENCY_BOUNDS_MS};
pub use ocr::PixelRead;
pub use capability::{base64, CapResult, Capability, ClipboardMode, Image};
pub use input::{foreground_gate, idle_enough, is_system_chord, password_safe_chord, same_number, step_value, yield_then_gate_then_send, yield_to_human, yield_to_human_with, Step, YIELD_IDLE_SECS, YIELD_MAX_WAIT_MS};
pub use keys::{parse_chord, Chord, Key, Mods, Named};
pub use menu::{MenuError, MenuItem};
pub use plan::{Facts as PlanFacts, Foreground, Heal, Plan, Verdict as PlanVerdict};
pub use undo::{UndoRecord, MAX_DEPTH as UNDO_DEPTH};
pub use outcome::{settings_url, Check, Outcome};
pub use pointer::{Anchor, AnchorError, Button, Fraction, Pointer, PointerArgs, ScrollUnit, Spot, MAX_COORD, MAX_MARGIN, MAX_SCROLL_LINES, MAX_SCROLL_PIXELS};
pub use policy::{AskRules, Explanation, ForegroundRule, Policy, PolicyFile, SiteAsk, ASK_KINDS, MAX_POLICY_BYTES, POLICY_VERSION};
pub use caps::{caps_of_action, caps_of_capability, caps_of_kind, Cap, CapRules, CapSet, CapSource, CapVerdict, Decision, CAPS};
pub use policy_reload::{file_name as policy_file_name, policy_hash, read_once as read_policy_once, Effective, PolicyFlags, PolicyReloader, Reload, ReloadOutcome};
pub use refs::{is_ref, RefError, RefTable};
pub use risky::{risky_at_point, risky_label, risky_node, risky_title, PointRisk, RiskyHit, RiskyMode};
pub use stop::{StopDetector, BOUNCE as STOP_BOUNCE, MAX_TAP as STOP_MAX_TAP, WINDOW as STOP_WINDOW};
// ---- r4.5 secrets ----
pub use secrets::{accepts_secret, binding_allows, secret_as_value, check_secrets_file, keychain_argv, valid_secret_name, vault_mode_ok, wipe_string, Secret, Secrets};
// ---- end r4.5 secrets ----
// ---- wave3/windows ----
pub use protect::{Protected, ProtectedKind};
pub use window::{apply as apply_window, check as check_window, close_risk, failure_detail as window_failure_detail, resolve as resolve_window, CloseRisk, Resolution, WindowArgs, WindowInfo, WindowOp, WindowSystem};
// ---- end wave3/windows ----
pub use views::{Base, TreeRead, TreeReadWire, KEPT_VIEWS};
pub use settle::{Recv, SettleConfig, SettleEnd, SettleReport, Settler, DEFAULT_CAP_MS, DEFAULT_QUIET_MS, EVENT_BUFFER, MAX_QUIET_MS};
pub use tree::{child_id, long_role, name_looks_secret, short_role, Bounds, Fmt, one_line, parse_path, quote, quote_title, shown, snippet, token, Node, INTERACTIVE_ROLES, MAX_TITLE_CHARS};
// ---- taint guard and shadow policy (wave 2) ----
pub use fake_desktop::{CallHook, FakeDesktop, LiveCaps, SharedDesktop};
pub use shadow::{ShadowConfig, ShadowHit, ShadowReport, RULES as SHADOW_RULES};
pub use taint::{classify as classify_taint, AppClass, AppNames, Cross, ReadEffect, Source, TaintConfig, TaintMode, TaintState, CLIPBOARD as TAINT_CLIPBOARD};
// ---- end taint guard and shadow policy ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementId(pub String);

#[derive(Debug, Clone)]
pub enum Action {
    Click(ElementId),
    AppendText(ElementId, String),
    /// Replace the element's whole value, then read it back to check. Where a backend cannot, it says
    /// `Unsupported` rather than approximating.
    SetValue(ElementId, String),
    /// An accessibility action that moves no pointer and presses no key: scroll into view, focus, and
    /// so on. See `Verb`.
    Perform(ElementId, Verb),
    /// Insert text where the app's caret is, as if typed. Read back where the focused control's value
    /// can be read. Password fields are refused.
    TypeText(String),
    // ---- r4.5 secrets ----
    /// Type a secret at the caret. The value is not in the action: the engine loads it and passes it
    /// to `Platform::type_secret`. Logs, traces, plans and audits carry `name` only.
    TypeSecret { name: String },
    // ---- end r4.5 secrets ----
    /// Press a key or chord (`Return`, `cmd+a`), in the format `parse_chord` reads.
    Key(String),
    /// Start the app if it is not running. Without `activate` it is started in the background and, if it
    /// comes forward by itself, the front is handed back to the app that had it.
    Launch { activate: bool },
    /// Bring the app to the front. The one action that asks for the front on purpose.
    Activate,
    // ---- zoom and quit_app ----
    /// Ask the app to quit, the way the person would (cmd+q), and wait up to `quit::WAIT_MS` to see whether it
    /// did. Never a force: an app with unsaved documents may stay (then `verify_failed`; the MCP tool reports it as `still_running`).
    /// Refused for deskhand's own process and the app that is running the agent (see `quit::protected`).
    Quit,
    // ---- end zoom and quit_app ----
    /// Choose a menu item by the titles that lead to it (`["File", "Save As…"]`), through accessibility and
    /// without opening the menu where the app allows. Titles match after trimming and, failing an exact
    /// match, ignoring case and `...` for `…`; an ambiguous match, a disabled item and a submenu are
    /// refused (see `menu`). Not read back: a menu choice has no generic effect to read.
    Menu { path: Vec<String> },
    /// Put back the last value change (set, append, typing) this session made in the app, if the element
    /// still holds exactly what that change left. See `undo`.
    Undo,
    /// Click, hover, drag or scroll at a screen point or an element's centre (see `Pointer`). The one
    /// action that can land somewhere other than on a named element, so a backend checks the point is in
    /// the app's own window, and where it needs the app in front it says `foreground_required`.
    Pointer(Pointer),
    // ---- wave3/windows ----
    /// Change one window of the app (see `window`): `id` is the window's id from `list_windows`, `title` the
    /// title it was listed under (the engine fills it in, so a window that moved to another position is not
    /// mistaken for it), and `op` what to do. Through accessibility only: no pointer, no keys.
    Window { id: String, title: Option<String>, op: WindowOp },
    // ---- end wave3/windows ----
}

impl Action {
    /// Whether this action is meant to put its app in front, so the focus guard must not call that a
    /// steal or undo it.
    pub fn wants_front(&self) -> bool { matches!(self, Action::Activate | Action::Launch { activate: true }) }
}

/// What `Action::Perform` does to an element. Every one is delivered through the accessibility API
/// (no pointer, no key events), so none of them can land on the wrong window or interleave with what
/// the person is typing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verb {
    ScrollToVisible,
    Focus,
    ShowMenu,
    Increment,
    Decrement,
    /// Select `len` characters from character offset `start` (`len` 0 puts the caret there).
    Select { start: usize, len: usize },
    /// Move the scroll area at or above the element by `dy` lines down (negative: up) and `dx` lines right (negative: left), through the
    /// area's own scroll bars. It moves no pointer and posts no event, so the app can stay in the background; an area with no scroll bar to
    /// move says `Unsupported`.
    Scroll { dy: i32, dx: i32 },
}

impl Verb {
    /// The wire and trace spelling: `focus`, `scroll_to_visible`, `select:3:5`.
    pub fn label(&self) -> String {
        match self {
            Verb::ScrollToVisible => "scroll_to_visible".into(),
            Verb::Focus => "focus".into(),
            Verb::ShowMenu => "show_menu".into(),
            Verb::Increment => "increment".into(),
            Verb::Decrement => "decrement".into(),
            Verb::Select { start, len } => format!("select:{start}:{len}"),
            Verb::Scroll { dy, dx } => format!("scroll:{dy}:{dx}"),
        }
    }

    pub fn parse(s: &str) -> Option<Verb> {
        Some(match s {
            "scroll_to_visible" => Verb::ScrollToVisible,
            "focus" => Verb::Focus,
            "show_menu" => Verb::ShowMenu,
            "increment" => Verb::Increment,
            "decrement" => Verb::Decrement,
            _ if s.starts_with("scroll:") => {
                let mut p = s.strip_prefix("scroll:")?.splitn(2, ':');
                let (dy, dx): (i32, i32) = (p.next()?.parse().ok()?, p.next()?.parse().ok()?);
                if dy.abs() > 100 || dx.abs() > 100 || (dy == 0 && dx == 0) { return None; }
                Verb::Scroll { dy, dx }
            }
            _ => {
                let mut p = s.strip_prefix("select:")?.splitn(2, ':');
                Verb::Select { start: p.next()?.parse().ok()?, len: p.next()?.parse().ok()? }
            }
        })
    }
}

/// Supplies elements for apps whose accessibility tree is empty (games, canvases, some Electron
/// views), usually by reading pixels. The kernel only defines the hook: it calls the provider when
/// the platform returns a tree with nothing in it, labels the result, and counts it. The provider
/// (OCR, a vision model) is not part of the kernel. Provided nodes cannot be pressed or typed into (no
/// accessibility action reaches them); a node with role `AXPixelText` can be aimed at by a pointer tool,
/// which the engine does by reading again and finding it by its text and place (see `ocr`).
pub trait PixelProvider: Send + Sync {
    fn read(&self, app: &str) -> Result<Vec<Node>, ErrorCode>;
    /// `read` with what else the provider knows: the region the nodes were read from, how many it left
    /// out, and what to tell the reader. The engine asks this one.
    fn read_region(&self, app: &str) -> Result<ocr::PixelRead, ErrorCode> { self.read(app).map(ocr::PixelRead::plain) }
    /// Why the last `read_region` failed, when there is more to say than its code (what to install, what is
    /// missing), taken: a second call gives `None`. The engine shows it as the detail of the refusal, or in the
    /// note of an empty tree. Default: nothing more to say.
    fn failure_detail(&self) -> Option<String> { None }
}

/// Where a file chosen in an app's Open panel would go, as far as the platform can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerPage {
    /// The panel holds no web content and belongs to no web page: a file goes to the app itself.
    Native,
    /// The panel belongs to this one web page (an http(s) address).
    Page(String),
    /// The platform could not tell (more than one web page or origin in the window, a page address it could not read, or no such panel):
    /// a browser's panel in this state is given no file.
    Unknown,
}

/// A per-OS backend. Implementations do the OS work and the read-back; the
/// `Engine` adds policy, timing, focus-steal detection and metrics.
pub trait Platform {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode>;
    /// The fallback for apps whose tree is empty, if this backend has one (macOS: OCR through Vision). The
    /// engine uses it unless told otherwise (`Engine::with_pixels`). Default: none.
    fn pixel_provider(&self) -> Option<Box<dyn PixelProvider>> { None }
    /// Whether this app may be read from its pixels at all. A page a browser extension serves is read through the
    /// browser tools, where the site policy decides; a picture of its window would go around that. Default: yes.
    fn pixels_allowed(&self, _app: &str) -> bool { true }
    /// The compact tree unless `menus` (which asks for everything): menus closed and, where the backend
    /// can tell, elements scrolled out of view left out. The default reads everything and closes menus
    /// afterwards; a backend that can skip reading them (macOS) overrides this and saves the time.
    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        let t = self.tree(app)?;
        Ok(if menus { t } else { t.compact() })
    }
    /// Returns an `Outcome` with `elapsed_ms`/`focus_stolen` unset (the engine fills them).
    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode>;
    // ---- r4.5 secrets ----
    /// Type `secret` at the caret of `app`. The value is not an `Action`, so a backend that records
    /// actions cannot log it. Default: unsupported (Linux, Windows, and any backend that does not type).
    fn type_secret(&self, _app: &str, _secret: &Secret) -> Result<Outcome, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    // ---- end r4.5 secrets ----
    /// Whether this action only works while the app is in front (on macOS a `cmd` chord, which the front
    /// app's menu bar handles), and if so whether it is. A dry run reports it; `act` refuses such an action
    /// with `ForegroundRequired`.
    fn foreground(&self, _app: &str, _action: &Action) -> Foreground { Foreground::NotNeeded }
    /// How long the person has been away from the keyboard and mouse, in seconds (`None`: cannot tell). The engine reads
    /// it before it brings an app forward for one action (`--foreground allow`) and before it hands the front back.
    fn user_idle_secs(&self) -> Option<f64> { None }
    /// Bring the app named by a frontmost identity (as `frontmost` gives it) back to the front, and say whether it is
    /// there now. Default: the backend's own activate, by the name in the identity.
    fn hand_front_back(&self, identity: &str) -> bool {
        let name = identity.split_once(" [").map_or(identity, |(n, _)| n);
        self.act(name, &Action::Activate).is_ok()
    }
    /// Names of the running apps this backend can read, each exactly as `tree`/`act` accept it.
    /// Default: not supported.
    fn apps(&self) -> Result<Vec<String>, ErrorCode> { Err(ErrorCode::Unsupported) }
    // ---- zoom and quit_app ----
    /// `apps` with what the backend can say about each app besides its name (bundle id, pid, window count). The
    /// default knows only the names; a backend that knows more overrides it and lists the same apps `apps` does.
    fn app_infos(&self) -> Result<Vec<AppInfo>, ErrorCode> { Ok(self.apps()?.into_iter().map(AppInfo::named).collect()) }
    /// Why this app may not be asked to quit, or `None`: it is deskhand itself or runs the agent (the process chain
    /// that started deskhand, and the chains above the session's client: the process on the other end of the socket as
    /// the kernel says, and the one the client names). The engine refuses before anything is sent and the platform checks again.
    /// Default: nothing is protected (a platform that cannot quit refuses the request itself as `unsupported`).
    fn quit_refusal(&self, _app: &str, _host_pids: &[u32]) -> Option<String> { None }
    /// Ask the app to quit (`Action::Quit`), with the processes that run the session's client so the platform repeats its
    /// protection with them, resolving the app once and judging and asking about that same process. Default: `act`.
    fn quit(&self, app: &str, _host_pids: &[u32]) -> Result<Outcome, ErrorCode> { self.act(app, &Action::Quit) }
    // ---- end zoom and quit_app ----
    /// Other names the same app goes by (e.g. the names on the `.app` bundles around its executable,
    /// outermost first, so the LAST is the app's own). A deny is checked against all of them; an allow
    /// only against the last. Default: none known.
    /// A clipboard or screenshot request (see `Capability`). The engine has already checked the policy.
    /// Default: not supported.
    fn capability(&self, _req: &Capability) -> Result<CapResult, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The app the system would open `argument` (an address or an absolute path, already judged) with, by the name the policy knows it
    /// by; `None` when this platform cannot say.
    fn default_opener(&self, _argument: &str) -> Option<String> { None }
    /// The app the system would open things of `argument`'s kind with (by its file name's extension), for a path the platform
    /// cannot answer `default_opener` for (one that is not there); `None` when this platform cannot say.
    fn default_opener_for_type(&self, _argument: &str) -> Option<String> { None }
    /// Whether a local file may be handed to an app (chosen in an Open panel) and, if so, the place it really is (links followed);
    /// the refusal otherwise. Nothing may, unless a platform says so: choosing a file gives an app its contents.
    fn judge_file(&self, _path: &str) -> Result<String, ErrorCode> { Err(ErrorCode::PolicyBlocked) }
    /// The address of the page an app's Open panel was opened from (an http(s) address; only its host is ever shown or judged), when the platform can tell, so the site rules can
    /// judge where a chosen file would go.
    fn picker_page(&self, _app: &str, _picker_id: &str) -> PickerPage { PickerPage::Unknown }
    fn aliases(&self, _app: &str) -> Vec<String> { vec![] }
    /// Whether launching on this platform cannot be checked against a deny list, because a launcher can start
    /// another program than the one named (a Linux desktop entry runs whatever its command says). Then, under
    /// a policy with no allow-list, a launch is refused: the person must name the id they mean in an allow-list
    /// (an explicit permission for that id) or start the app themselves. Default: no.
    fn launch_needs_allow(&self) -> bool { false }
    /// The app's own name, the only other name an allow-list may be compared with: the innermost bundle
    /// around the process, never an outer app's (a helper inside `Zen.app` is `Zen Helper`, not `Zen`) and
    /// never a process name that merely differs. Default: the last alias, for backends whose aliases end
    /// with it.
    fn own_name(&self, app: &str) -> Option<String> { self.aliases(app).last().cloned() }
    /// Focus protection. A backend that can watch the front app cheaply keeps a `FocusWatch`: the engine
    /// says when an action starts (`focus_begin`, with who is in front) and when it returns (`focus_end`),
    /// the backend samples the front for a while after and may hand it back, and the engine collects
    /// what happened with `focus_events`. Defaults do nothing, so a backend that cannot is unaffected.
    fn focus_begin(&self, _app: &str, _seq: u64, _before: Option<&str>) {}
    fn focus_end(&self) {}
    /// The action numbered `seq` returned. Actions on different apps can be in the platform together (F5), so a backend that keeps
    /// a window per action closes this one's and no other's. Default: `focus_end`, which closes the latest.
    fn focus_end_for(&self, _seq: u64) { self.focus_end() }
    fn focus_events(&self) -> Vec<FocusEvent> { vec![] }
    /// Whether to bring the previous app back after a steal (default: only report).
    fn set_focus_restore(&self, _on: bool) {}
    /// Name of the app that currently has focus, if the backend can tell.
    fn frontmost(&self) -> Option<String> { None }
    /// Start delivering this app's change events to `sink` until the `Subscription` is dropped.
    /// Backends call `sink` from their own thread. Default: not supported.
    fn subscribe(&self, _app: &str, _sink: EventSink) -> Result<Subscription, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    /// Whether the person asked to stop (Escape twice) since the last call, which clears it. A backend that
    /// can read the keyboard state without an event tap keeps a `StopDetector` and answers; the default
    /// never reports a stop, so a backend that cannot is unaffected.
    fn take_user_stop(&self) -> bool { false }
    // ---- wave2/browser: which session is calling, for a backend that keeps per-session state (a browser's tabs) ----
    /// The hub says which session the next call is for (`None`: no session, an in-process engine). A backend
    /// with per-session state keys it by this. Default: nothing to do.
    fn set_session(&self, _session: Option<&str>) {}
    /// A session's lease on `app` lapsed or was released: forget what only a lease justified (a browser's
    /// current tab). Default: nothing to do.
    fn lease_ended(&self, _app: &str, _session: &str) {}
    // ---- end wave2/browser ----
    /// Permission and environment checks for `deskhand doctor`.
    fn diagnostics(&self) -> Vec<Check> { vec![] }
    /// Why a call about `app` just failed `unavailable`, when the backend knows more than the code says (R6.6: a
    /// browser extension that stopped answering and is reconnecting). Default: nothing more to say.
    fn unavailable_detail(&self, _app: &str) -> Option<String> { None }
    /// Why an action just failed `unsupported`, when the backend knows more than the code says (R5.4: a Linux
    /// Wayland session refusing synthetic keys, pointer input or window activation). Default: nothing more to say.
    fn unsupported_detail(&self, _action: &Action) -> Option<String> { None }
    /// Why a read of a running app came back empty or near-empty (R4.9). Asked only when a read
    /// already looks empty or near-empty; healthy reads never call it. Default: unknown (`None`).
    fn empty_tree_cause(&self, _app: &str) -> Option<EmptyTreeCause> { None }
    /// How many times the page `app` shows has changed shape since it was first read (a layout that has more, fewer or other
    /// controls or words; typing into a field is not one): the page-change counter. A backend with pages counts it; the
    /// engine keeps the count each read was served at, so that an id the page changed under is refused as stale and says by
    /// how many changes. Default: none (a desktop app's ids are not about page versions).
    fn page_epoch(&self, _app: &str) -> Option<u64> { None }
    // --- app fingerprints: begin
    /// Whether the app ships the Electron framework (so its accessibility tree needs the opt-in). Asked once
    /// per app per process, for the hint on its first read. Default: not known, so no.
    fn is_electron(&self, _app: &str) -> bool { false }
    /// Whether the table of shipped app facts (`fingerprint`) applies on this platform. It holds behaviour that
    /// was measured on macOS, so only that backend says yes; elsewhere a hint is built from what was learned.
    fn shipped_app_hints(&self) -> bool { false }
    // --- app fingerprints: end
    // ---- r5.5: a read that does not hold the hub lock, and the event-id caches' counters ----
    /// A handle that reads from any thread while other calls run, so the hub does not have to hold its lock for the
    /// whole of a read (one hung app would otherwise freeze every session). It must be safe to use concurrently with
    /// every other method of this backend. Default: none (every call is made under the hub lock, as before).
    fn live_source(&self) -> Option<std::sync::Arc<dyn LiveSource>> { None }
    /// How many window and element lookups made for change events were answered from a short-lived cache and how many
    /// were asked for again (see `enumcache`). Default: no cache, nothing counted.
    fn cache_stats(&self) -> CacheStats { CacheStats::default() }
    // ---- end r5.5 ----
    // ---- r0.5: accessibility / platform call counters ----
    /// How many OS / accessibility / platform calls this backend made during tree reads (`metrics.platform_calls`).
    /// Backends that count inside their read path return `Some(count)`; `None` lets the engine count each
    /// `Platform::tree` / `Platform::tree_view` boundary call instead.
    fn platform_calls(&self) -> Option<u64> { None }
    // ---- end r0.5 ----
}

/// What a backend lets the hub use without the hub lock (see `Platform::live_source`).
pub trait LiveSource: Send + Sync {
    /// Whether this handle answers for `app`. A backend that routes some apps elsewhere (a browser's tabs go to its
    /// extension) says no for those, and the hub then makes the call the old way, under its lock. Default: yes.
    fn serves(&self, _app: &str) -> bool { true }
    /// The same answer as `Platform::tree_view`.
    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode>;
    /// A quick look at whether `app` answers at all, made before an action is let in: `Err(Unavailable)` says it does not
    /// (the call timed out), and the action is refused without taking the lock. Any other answer, including other errors, lets the
    /// action go on to the engine, which judges it as always. Default: no probe.
    fn probe(&self, _app: &str) -> Result<(), ErrorCode> { Ok(()) }
    /// Whether `act` below may be used for `app` (F5): the backend can make the platform call of an action from any thread while
    /// other calls run, including actions on other apps. Default: no, and every action is made under the hub lock as before.
    fn can_act(&self, _app: &str) -> bool { false }
    /// The same answer as `Platform::act`, made without the hub lock. Only called for an app `can_act` said yes to, for an action
    /// that is a plain `Platform::act` call (never a quit, a secret, or one that brings its app forward). The hub has taken this
    /// app's lane, so no other action on `app` is in it, but actions on other apps and reads of this one are.
    fn act(&self, _app: &str, _action: &Action) -> Result<Outcome, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The same answer as `Platform::unavailable_detail`, asked right after a call of this handle that came back `unavailable`.
    /// A backend that keeps the reason for the last failure per thread (macOS does) keeps it on the thread that made the call, so
    /// the hub asks on that thread, at once, and carries what it says to wherever the answer is recorded. Default: none.
    fn unavailable_detail(&self, _app: &str) -> Option<String> { None }
    // ---- F5, the rest of the split: what an action that is not a plain call needs, and a `capability` ----
    /// The hub tells this handle which session the next call is for, on the thread that is about to call (a backend whose calls
    /// depend on the session, a browser's tabs, keeps it per thread: calls from other threads run beside this one). Default: nothing.
    fn scope(&self, _session: &str) {}
    /// Whether `quit` below may be used for `app`. Default: no.
    fn can_quit(&self, _app: &str) -> bool { false }
    /// The same answer as `Platform::quit`, made without the hub lock, with the processes that run the session's client.
    fn quit(&self, _app: &str, _host_pids: &[u32]) -> Result<Outcome, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// Whether `type_secret` below may be used for `app`. Default: no.
    fn can_type_secret(&self, _app: &str) -> bool { false }
    /// The same answer as `Platform::type_secret`, made without the hub lock. The engine loaded the value under the lock and hands it
    /// over for this one call; it is never logged and is overwritten when dropped.
    fn type_secret(&self, _app: &str, _secret: &Secret) -> Result<Outcome, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The same answer as `Platform::foreground`: whether the action only works with the app in front, and whether it is. Used to
    /// wait for an app that was asked to come forward for one action (`--foreground allow`). Default: not needed.
    fn foreground(&self, _app: &str, _action: &Action) -> Foreground { Foreground::NotNeeded }
    /// Whether `action` on `app` uses something every app shares: the keyboard focus, the pointer or the front (a key, typed text and
    /// a pointer action on a backend that sends them to whichever window is in front; bringing an app forward, activating, launching
    /// to the front, raising or quitting one). Such actions are taken one at a time across all apps, in addition to one at a time per
    /// app, or two of them on different apps could land in each other's window. Default: no (macOS delivers keys and pointer
    /// events to the app's own process, so only the actions that move the front need it).
    fn uses_front(&self, _app: &str, _action: &Action) -> bool { false }
    /// The same answer as `Platform::picker_page`: what page an app's Open panel belongs to, for the site rules that judge a file chosen in
    /// it. Default: not known.
    fn picker_page(&self, _app: &str, _picker_id: &str) -> PickerPage { PickerPage::Unknown }
    /// Whether `capability` below may be used for `req`. Default: no, and the request is made under the hub lock as before.
    fn can_capability(&self, _req: &Capability) -> bool { false }
    /// The same answer as `Platform::capability`, made without the hub lock.
    fn capability(&self, _req: &Capability) -> Result<CapResult, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// Whether `apps` and `app_infos` below may be used (F5): the backend can list the running apps from any thread while other calls run.
    /// Default: no, and a listing is made under the hub lock as before.
    fn can_list_apps(&self) -> bool { false }
    /// The same answer as `Platform::apps`, made without the hub lock.
    fn apps(&self) -> Result<Vec<String>, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The same answer as `Platform::app_infos`, made without the hub lock.
    fn app_infos(&self) -> Result<Vec<AppInfo>, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// Whether `subscribe` below may be used for `app` (F5). Default: no, and a watch is started under the hub lock as before.
    fn can_subscribe(&self, _app: &str) -> bool { false }
    /// The same answer as `Platform::subscribe`, made without the hub lock (starting a watch asks the app for its elements, which a
    /// hung app does not answer).
    fn subscribe(&self, _app: &str, _sink: EventSink) -> Result<Subscription, ErrorCode> { Err(ErrorCode::Unsupported) }
}

#[cfg(test)]
mod verb_tests {
    use super::Verb;

    #[test]
    fn every_verb_round_trips_through_its_label() {
        for v in [Verb::ScrollToVisible, Verb::Focus, Verb::ShowMenu, Verb::Increment, Verb::Decrement, Verb::Select { start: 3, len: 5 }, Verb::Select { start: 0, len: 0 }, Verb::Scroll { dy: 5, dx: 0 }, Verb::Scroll { dy: -100, dx: 3 }, Verb::Scroll { dy: 0, dx: -1 }] {
            assert_eq!(Verb::parse(&v.label()), Some(v));
        }
    }

    #[test]
    fn nonsense_is_not_a_verb() {
        for s in ["", "press", "select", "select:1", "select:a:b", "select:1:2:3", "select:-1:2", "Focus", "scroll", "scroll:1", "scroll:a:b", "scroll:0:0", "scroll:101:0", "scroll:0:-101", "scroll:1:2:3"] {
            assert_eq!(Verb::parse(s), None, "{s:?}");
        }
    }
}
