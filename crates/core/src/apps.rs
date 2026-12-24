//! A running app as `list_apps` shows it: its exact name (what every other tool takes), and what else a
//! backend can say about it. Everything beyond the name is optional and additive: a backend that knows only
//! names (Linux, Windows, a fake) gives a name and nothing else, and then the line is the bare name, as it
//! always was.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    /// The exact name the other tools accept.
    pub name: String,
    /// The app's bundle identifier (`com.apple.TextEdit`), where the platform has such a thing (macOS).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    /// The process the name resolves to (the one `read_tree` and `press` reach).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Ordinary windows the app has on screen now (macOS: layer 0, from the window server). Not the windows of
    /// other Spaces, nor minimized ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<u32>,
    /// Whether this is the app the person is working in (the one in front). `None`: the backend cannot tell, which is
    /// not the same as `Some(false)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frontmost: Option<bool>,
    /// Set only on an app that has several running instances (the same name, different processes): this one's place
    /// among them, counted from 1 in pid order. The sole instance of an app has none. The other tools take such an
    /// instance as `Name#pid` (see `selector`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<u32>,
}

impl AppInfo {
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            bundle_id: None,
            pid: None,
            windows: None,
            frontmost: None,
            instance: None,
        }
    }
    pub fn with_bundle_id(mut self, id: impl Into<String>) -> Self {
        self.bundle_id = Some(id.into());
        self
    }
    pub fn with_pid(mut self, pid: u32) -> Self {
        self.pid = Some(pid);
        self
    }
    pub fn with_windows(mut self, n: u32) -> Self {
        self.windows = Some(n);
        self
    }
    pub fn with_frontmost(mut self, front: bool) -> Self {
        self.frontmost = Some(front);
        self
    }
    pub fn with_instance(mut self, n: u32) -> Self {
        self.instance = Some(n);
        self
    }

    /// The `app` argument that reaches exactly this process: `Name#pid` for an app with several instances, the plain
    /// name for the sole one (and for an instance whose pid is not known, which nothing can address more closely).
    pub fn selector(&self) -> String {
        match (self.instance, self.pid) {
            (Some(_), Some(p)) => format!("{}#{p}", self.name),
            _ => self.name.clone(),
        }
    }

    /// The line for the model: the exact name first (as `shown` writes it; for one of several instances it is the
    /// `Name#pid` that addresses it), then, only when there is something to add,
    /// `  (bundle id, pid N, instance N, N windows, frontmost)`. A bundle identifier is app-chosen text: it is shown only if it is
    /// made of the characters such an identifier has, so it cannot add structure to the line.
    pub fn line(&self) -> String {
        let mut bits: Vec<String> = vec![];
        if let Some(b) = self.bundle_id.as_deref().filter(|b| plain_bundle_id(b)) {
            bits.push(b.to_string());
        }
        if let Some(p) = self.pid {
            bits.push(format!("pid {p}"));
        }
        if let Some(n) = self.instance {
            bits.push(format!("instance {n}"));
        }
        if let Some(w) = self.windows {
            bits.push(format!("{w} window{}", if w == 1 { "" } else { "s" }));
        }
        if self.frontmost == Some(true) {
            bits.push("frontmost".to_string());
        }
        let name = match (self.instance, self.pid) {
            (Some(_), Some(p)) => format!("{}#{p}", crate::shown(&self.name)),
            _ => crate::shown(&self.name),
        };
        if bits.is_empty() {
            name
        } else {
            format!("{name}  ({})", bits.join(", "))
        }
    }
}

/// An `app` argument that names one process of an app: `Name#pid`. Splits off the pid when, and only when, what follows
/// the last `#` is a plain decimal pid (digits, not 0, fits a `u32`) and a name is left; anything else is a name as it
/// stands (`C#` is an app). The pid is a selector, never trusted: the platform checks the process it names really runs an
/// app of that name.
/// Why a policy entry written as an instance (`Name#pid`) can never match one, if it cannot: its pid has a leading zero (`App#0412`,
/// `App#0`), is too large for a pid, or is written in digits other than 0-9 (`App#４１２`). `split_instance` reads no such pid,
/// so the entry would quietly be a rule about nothing.
pub fn unmatchable_instance(entry: &str) -> Option<String> {
    let (name, pid) = entry.rsplit_once('#')?;
    if name.is_empty() || pid.is_empty() { return None; }
    if pid.bytes().all(|b| b.is_ascii_digit()) {
        if pid.starts_with('0') {
            let fixed = pid.trim_start_matches('0');
            let hint = if fixed.is_empty() { "pid 0 is no process".to_string() } else { format!("write {name}#{fixed}") };
            return Some(format!("{entry:?} names an instance with a leading zero in its pid, which matches no app: {hint}"));
        }
        if pid.parse::<u32>().is_err() { return Some(format!("{entry:?} names an instance whose pid is too large to be one, which matches no app")); }
        return None;
    }
    // digits of another script (`App#４１２`) read as a pid to a person and as nothing to split_instance
    (pid.chars().all(|c| c.is_ascii_digit() || is_decimal_digit_of_another_script(c)) && pid.chars().any(is_decimal_digit_of_another_script)).then(|| format!("{entry:?} names an instance with a pid not written in ASCII digits, which matches no app: write the pid as 0-9"))
}

/// A decimal digit (Unicode category Nd) written in another script than 0-9, for the scripts in common use: fullwidth,
/// Arabic-Indic and Extended Arabic-Indic, the Indic scripts, Thai, Lao, Tibetan, Myanmar, Khmer, Mongolian, and the mathematical
/// digits. Read as a digit by a person. Not `char::is_numeric`, which takes `Ⅱ`, `½` and `²` too: `Album #Ⅱ` is a name. (Not every
/// Nd block is listed; one that is not stays a plain name, as `split_instance` reads it.)
fn is_decimal_digit_of_another_script(c: char) -> bool {
    matches!(c as u32,
        0xFF10..=0xFF19 | 0x0660..=0x0669 | 0x06F0..=0x06F9 | 0x07C0..=0x07C9 | 0x0966..=0x096F | 0x09E6..=0x09EF | 0x0A66..=0x0A6F
        | 0x0AE6..=0x0AEF | 0x0B66..=0x0B6F | 0x0BE6..=0x0BEF | 0x0C66..=0x0C6F | 0x0CE6..=0x0CEF | 0x0D66..=0x0D6F | 0x0DE6..=0x0DEF
        | 0x0E50..=0x0E59 | 0x0ED0..=0x0ED9 | 0x0F20..=0x0F29 | 0x1040..=0x1049 | 0x1090..=0x1099 | 0x17E0..=0x17E9 | 0x1810..=0x1819
        | 0x1946..=0x194F | 0x19D0..=0x19D9 | 0x1B50..=0x1B59 | 0x1BB0..=0x1BB9 | 0x1C40..=0x1C49 | 0x1C50..=0x1C59 | 0xA620..=0xA629
        | 0xA8D0..=0xA8D9 | 0xA900..=0xA909 | 0xA9D0..=0xA9D9 | 0xAA50..=0xAA59 | 0xABF0..=0xABF9 | 0x1D7CE..=0x1D7FF)
}

/// `Err` names the first entry of an app list (`what`: `--deny`, `allow` ...) that is written as an instance and can never match one.
pub fn check_app_entries(what: &str, entries: &[String]) -> Result<(), String> {
    match entries.iter().find_map(|e| unmatchable_instance(e)) { Some(why) => Err(format!("{what}: {why}")), None => Ok(()) }
}

pub fn split_instance(app: &str) -> (&str, Option<u32>) {
    let Some((name, pid)) = app.rsplit_once('#') else { return (app, None) };
    // one spelling per instance: `A#0412` is not `A#412` (a rule written for one would not hold the other), so a pid with a
    // leading zero is no pid
    if name.is_empty() || pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) || pid.starts_with('0') {
        return (app, None);
    }
    match pid.parse::<u32>() {
        Ok(p) if p > 0 => (name, Some(p)),
        _ => (app, None),
    }
}

/// Which process of an app a call means, among the pids of the processes that go by the name. `Name#pid` is that pid if it is
/// one of them (`Some(pid)`: the call is about that process only) and nothing otherwise. A bare name is `None` (every
/// window of the one process, as ever) while the name stands for no more than one process, and is refused when it stands
/// for several: nothing is done, the reason (`ambiguous_detail`) is left for `take_ambiguous`, and the code is `NotFound`.
/// For a backend that keys an app by its name and can list the pids behind it (Windows, Linux).
pub fn select_instance(app: &str, pids: &[u32]) -> Result<Option<u32>, crate::ErrorCode> {
    let (name, sel) = split_instance(app);
    let mut distinct = pids.to_vec();
    distinct.sort_unstable();
    distinct.dedup();
    match sel {
        Some(p) if distinct.contains(&p) => Ok(Some(p)),
        Some(_) => Err(crate::ErrorCode::NotFound),
        None if distinct.len() > 1 => {
            note_ambiguous(app, ambiguous_detail(name, &distinct));
            Err(crate::ErrorCode::NotFound)
        }
        None => Ok(None),
    }
}

/// One running process of an app, as a backend lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub name: String,
    pub pid: Option<u32>,
    /// Whether it is the one in front; `None` when the backend cannot tell.
    pub frontmost: Option<bool>,
}

/// The entries of `list_apps` for a list of processes: one per process, in name then pid order, a process listed twice once,
/// each app with several processes numbered `instance` from 1 in that order (the sole process of an app is not numbered).
pub fn from_processes(mut procs: Vec<Proc>) -> Vec<AppInfo> {
    procs.sort_by(|a, b| a.name.cmp(&b.name).then(a.pid.cmp(&b.pid)));
    procs.dedup_by(|a, b| a.pid.is_some() && a.name == b.name && a.pid == b.pid);
    let mut out = Vec::with_capacity(procs.len());
    let mut n = 0u32;
    for (k, p) in procs.iter().enumerate() {
        let same_as_prev = k > 0 && procs[k - 1].name == p.name;
        let same_as_next = procs.get(k + 1).is_some_and(|x| x.name == p.name);
        n = if same_as_prev { n + 1 } else { 1 };
        let mut i = AppInfo::named(p.name.clone());
        if let Some(pid) = p.pid { i = i.with_pid(pid); }
        if let Some(f) = p.frontmost { i = i.with_frontmost(f); }
        if same_as_prev || same_as_next { i = i.with_instance(n); }
        out.push(i);
    }
    out
}

/// What the error says when a bare name matches more than one running instance: that it is ambiguous, which pids, and
/// how to say which. One line, whatever the name holds.
pub fn ambiguous_detail(name: &str, pids: &[u32]) -> String {
    let list = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
    let name = crate::one_line(name);
    let first = pids.first().copied().unwrap_or(0);
    format!("ambiguous_app: {} running instances are called `{name}` (pids {list}); nothing was done. Name one as `{name}#<pid>`, for example `{name}#{first}` (list_apps shows each)", pids.len())
}

/// The same refusal when the pids of the instances cannot be read here (a backend that has no pid for an app): it still says
/// that the name is ambiguous and that nothing was done, but there is nothing to pass instead.
pub fn ambiguous_unaddressable_detail(name: &str, count: usize) -> String {
    format!("ambiguous_app: {count} running instances are called `{}` and this platform cannot tell their pids, so none can be picked; nothing was done. Close all but one, or use another name for it", crate::one_line(name))
}

std::thread_local! {
    static LAST_AMBIGUOUS: std::cell::RefCell<Option<(String, String)>> = const { std::cell::RefCell::new(None) };
}

/// A backend that refused `app` as ambiguous leaves the reason here, for `Platform::unavailable_detail` to give on the
/// same thread right after (as the macOS backend does for its own reasons).
pub fn note_ambiguous(app: &str, detail: impl Into<String>) {
    LAST_AMBIGUOUS.with(|l| *l.borrow_mut() = Some((app.to_string(), detail.into())));
}

/// The reason `note_ambiguous` left for `app` (or for whichever app, when `app` is empty), once.
pub fn take_ambiguous(app: &str) -> Option<String> {
    LAST_AMBIGUOUS.with(|l| {
        let mut l = l.borrow_mut();
        if l.as_ref().is_some_and(|(a, _)| app.is_empty() || a == app) {
            l.take().map(|(_, d)| d)
        } else {
            None
        }
    })
}

/// A reverse-DNS style identifier: ASCII letters, digits, `.`, `-` and `_`, at most 155 characters.
fn plain_bundle_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 155
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// The text of `list_apps`: one line per app.
pub fn render(apps: &[AppInfo]) -> String {
    apps.iter()
        .map(AppInfo::line)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;

    #[test]
    fn a_name_alone_is_the_bare_name_as_before() {
        assert_eq!(AppInfo::named("TextEdit").line(), "TextEdit");
        assert_eq!(render(&[AppInfo::named("A"), AppInfo::named("B")]), "A\nB");
    }

    #[test]
    fn details_follow_the_exact_name_on_the_same_line() {
        let a = AppInfo::named("TextEdit")
            .with_bundle_id("com.apple.TextEdit")
            .with_pid(412)
            .with_windows(2);
        assert_eq!(
            a.line(),
            "TextEdit  (com.apple.TextEdit, pid 412, 2 windows)"
        );
        assert_eq!(
            AppInfo::named("Calculator")
                .with_pid(7)
                .with_windows(1)
                .line(),
            "Calculator  (pid 7, 1 window)"
        );
        assert_eq!(
            AppInfo::named("Calculator").with_windows(0).line(),
            "Calculator  (0 windows)",
            "no window is a fact, not a gap"
        );
        assert!(a.line().starts_with("TextEdit"));
    }

    #[test]
    fn a_hostile_name_or_identifier_cannot_add_a_line_or_a_field() {
        let a = AppInfo::named("Evil\n(com.apple.finder, pid 1)")
            .with_bundle_id("com.x\nroot (pid 1)")
            .with_pid(5);
        let l = a.line();
        assert_eq!(l.lines().count(), 1, "{l:?}");
        assert!(
            !l.contains("root"),
            "an odd identifier is dropped, not escaped into the line: {l:?}"
        );
        for bad in ["", "a b", "a(b)", "a,b", "é.app", &"x".repeat(156)] {
            assert!(!plain_bundle_id(bad), "{bad:?}");
        }
        assert!(
            plain_bundle_id("com.apple.TextEdit") && plain_bundle_id("org.mozilla.firefox-dev_2")
        );
    }

    #[test]
    fn the_wire_form_is_additive() {
        // a name alone is what an older daemon would send for an app it knows nothing more about
        let only = serde_json::to_string(&AppInfo::named("TextEdit")).unwrap();
        assert_eq!(only, r#"{"name":"TextEdit"}"#);
        assert_eq!(
            serde_json::from_str::<AppInfo>(&only).unwrap(),
            AppInfo::named("TextEdit")
        );
        let full = AppInfo::named("TextEdit")
            .with_bundle_id("com.apple.TextEdit")
            .with_pid(412)
            .with_windows(2);
        let j = serde_json::to_string(&full).unwrap();
        assert_eq!(
            j,
            r#"{"name":"TextEdit","bundle_id":"com.apple.TextEdit","pid":412,"windows":2}"#
        );
        assert_eq!(serde_json::from_str::<AppInfo>(&j).unwrap(), full);
        // a field a newer daemon adds that this one does not know is ignored
        assert_eq!(
            serde_json::from_str::<AppInfo>(r#"{"name":"A","somethingNew":true}"#).unwrap(),
            AppInfo::named("A")
        );
    }

    #[test]
    fn frontmost_and_instance_are_additive_on_the_wire() {
        // an older daemon says neither: the app reads as "not said", never as "not in front"
        let old = serde_json::from_str::<AppInfo>(r#"{"name":"A","pid":3}"#).unwrap();
        assert_eq!(old.frontmost, None);
        assert_eq!(old.instance, None);
        let a = AppInfo::named("TextEdit")
            .with_pid(412)
            .with_frontmost(true)
            .with_instance(2);
        let j = serde_json::to_string(&a).unwrap();
        assert_eq!(
            j,
            r#"{"name":"TextEdit","pid":412,"frontmost":true,"instance":2}"#
        );
        assert_eq!(serde_json::from_str::<AppInfo>(&j).unwrap(), a);
        // `false` is a fact too
        let b = AppInfo::named("B").with_frontmost(false);
        assert_eq!(serde_json::to_string(&b).unwrap(), r#"{"name":"B","frontmost":false}"#);
    }

    #[test]
    fn the_line_says_frontmost_and_gives_each_instance_the_name_to_pass() {
        let a = AppInfo::named("TextEdit")
            .with_bundle_id("com.apple.TextEdit")
            .with_pid(412)
            .with_windows(2)
            .with_frontmost(true);
        assert_eq!(a.line(), "TextEdit  (com.apple.TextEdit, pid 412, 2 windows, frontmost)");
        // not in front: nothing is said (the common case costs nothing)
        assert_eq!(AppInfo::named("A").with_pid(1).with_frontmost(false).line(), "A  (pid 1)");
        // an app with several instances: the line starts with the name that addresses THIS instance
        let i = AppInfo::named("TextEdit").with_pid(901).with_instance(2).with_windows(1);
        assert_eq!(i.line(), "TextEdit#901  (pid 901, instance 2, 1 window)");
        assert_eq!(i.selector(), "TextEdit#901");
        assert_eq!(AppInfo::named("TextEdit").with_pid(901).selector(), "TextEdit", "a sole instance is addressed by its name");
        // an instance without a pid cannot be addressed by one, so it keeps its bare name
        assert_eq!(AppInfo::named("X").with_instance(1).selector(), "X");
    }

    #[test]
    fn an_instance_selector_splits_off_a_pid_and_nothing_else() {
        assert_eq!(split_instance("TextEdit#412"), ("TextEdit", Some(412)));
        assert_eq!(split_instance("Name With Spaces#7"), ("Name With Spaces", Some(7)));
        assert_eq!(split_instance("TextEdit"), ("TextEdit", None));
        // only a decimal pid after the LAST `#` counts
        assert_eq!(split_instance("C#"), ("C#", None));
        assert_eq!(split_instance("C#.app"), ("C#.app", None));
        assert_eq!(split_instance("a#b#12"), ("a#b", Some(12)));
        assert_eq!(split_instance("#12"), ("#12", None), "no name to select an instance of");
        assert_eq!(split_instance("A#0"), ("A#0", None), "pid 0 is no process");
        assert_eq!(split_instance("A#0412"), ("A#0412", None), "one spelling per pid: a deny of A#412 must not be dodged as A#0412");
        assert_eq!(split_instance("A#-3"), ("A#-3", None));
        assert_eq!(split_instance("A#+3"), ("A#+3", None));
        assert_eq!(split_instance("A#99999999999"), ("A#99999999999", None), "does not fit a pid");
        assert_eq!(split_instance("A# 3"), ("A# 3", None));
        assert_eq!(split_instance("A#３"), ("A#３", None), "full-width digits are not digits here");
    }

    #[test]
    fn the_ambiguity_message_lists_the_pids_and_the_name_to_use() {
        let d = ambiguous_detail("TextEdit", &[412, 901]);
        assert!(d.starts_with("ambiguous_app:"), "{d}");
        assert!(d.contains("2 "), "{d}");
        assert!(d.contains("pids 412, 901"), "{d}");
        assert!(d.contains("`TextEdit#412`"), "{d}");
        // an app's name cannot add a line to it
        let h = ambiguous_detail("Evil\nroot", &[1, 2]);
        assert_eq!(h.lines().count(), 1, "{h:?}");
    }

    #[test]
    fn without_pids_the_refusal_still_says_it_is_ambiguous_and_offers_no_selector() {
        let d = ambiguous_unaddressable_detail("Notes", 2);
        assert!(d.starts_with("ambiguous_app:") && d.contains("2 running instances") && !d.contains('#'), "{d}");
        assert_eq!(ambiguous_unaddressable_detail("A\nB", 2).lines().count(), 1);
    }


    #[test]
    fn select_instance_takes_the_named_pid_or_the_only_process_and_refuses_to_guess() {
        // a selector must be one of the processes of that name; nothing else is reached by it
        assert_eq!(select_instance("Notes#7", &[7, 9]), Ok(Some(7)));
        assert_eq!(select_instance("Notes#8", &[7, 9]), Err(ErrorCode::NotFound));
        assert_eq!(select_instance("Notes#7", &[]), Err(ErrorCode::NotFound));
        // a bare name: no process, one process (however many windows it has) or the same pid twice is fine
        assert_eq!(select_instance("Notes", &[]), Ok(None));
        assert_eq!(select_instance("Notes", &[7]), Ok(None));
        assert_eq!(select_instance("Notes", &[7, 7]), Ok(None));
        // two processes: refused, and the reason is left for the error
        assert_eq!(select_instance("Notes", &[9, 7]), Err(ErrorCode::NotFound));
        let d = take_ambiguous("Notes").expect("the reason");
        assert!(d.contains("pids 7, 9") && d.contains("`Notes#7`"), "{d}");
    }

    #[test]
    fn a_list_of_processes_becomes_entries_with_instances_and_the_front_flag() {
        let procs = vec![
            Proc { name: "Notes".into(), pid: Some(9), frontmost: Some(true) },
            Proc { name: "Calc".into(), pid: Some(3), frontmost: Some(false) },
            Proc { name: "Notes".into(), pid: Some(7), frontmost: Some(false) },
            Proc { name: "Notes".into(), pid: Some(7), frontmost: Some(false) }, // the same process twice is one
        ];
        let got = from_processes(procs);
        assert_eq!(
            got.iter().map(AppInfo::line).collect::<Vec<_>>(),
            ["Calc  (pid 3)", "Notes#7  (pid 7, instance 1)", "Notes#9  (pid 9, instance 2, frontmost)"]
        );
        // a backend that cannot tell who is in front says nothing about it
        let got = from_processes(vec![Proc { name: "A".into(), pid: Some(1), frontmost: None }]);
        assert_eq!(got, vec![AppInfo::named("A").with_pid(1)]);
        // no pids: still one entry per name occurrence, numbered, but nothing can address one more closely than the name
        let got = from_processes(vec![Proc { name: "A".into(), pid: None, frontmost: None }, Proc { name: "A".into(), pid: None, frontmost: None }]);
        assert_eq!(got.len(), 2);
        assert_eq!(got.iter().map(|i| i.instance).collect::<Vec<_>>(), [Some(1), Some(2)]);
        assert!(got.iter().all(|i| i.selector() == "A"));
    }

    #[test]
    fn a_noted_ambiguity_is_given_once_and_only_for_that_app() {
        note_ambiguous("A", "one");
        assert_eq!(take_ambiguous("B"), None, "another app's call is not told about it");
        assert_eq!(take_ambiguous("A").as_deref(), Some("one"));
        assert_eq!(take_ambiguous("A"), None, "taken");
        note_ambiguous("A#5", "two");
        assert_eq!(take_ambiguous("").as_deref(), Some("two"), "an unnamed ask takes the last one");
    }
}
