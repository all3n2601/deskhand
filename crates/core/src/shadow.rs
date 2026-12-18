//! Shadow policy: evaluate rules STRICTER than the enforced ones for every call, enforce none of them,
//! and say what they would have blocked, so a team can see what turning a rule on would break before
//! it does.
//!
//! The rules are the real ones, not copies: `risky` calls `risky_node` through the same lookup the
//! enforced gate uses, `taint` runs the same `TaintState` with its own state, `allow` and `deny` ask
//! `Engine::permits` with a `Policy` built from the shadow lists. A shadow evaluation never changes an
//! outcome: it has no way to refuse, its errors are dropped, it keeps no state the enforced rules read
//! (it does not touch `served`, the budgets, the stop latch or the detail of a refusal), and a read it
//! needs is made straight on the platform and counted in `shadow_reads`, not in `reads`.
//!
//! What a hit says is one line, never typed text: the rule, the kind of action, the app, and for the risky
//! rule the label (quoted, as the enforced gate's own refusal quotes it).
use crate::{Action, AuditRecord};
use std::collections::BTreeMap;

/// What to preview. All off by default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShadowConfig {
    /// `--shadow-risky deny`: would the risky-action gate have refused this press?
    pub risky: bool,
    /// `--shadow-taint enforce`: would the taint guard (enforcing, with the `--taint-trust` and
    /// `--taint-untrusted` lists) have refused this action?
    pub taint: bool,
    /// `--shadow-allow a,b`: would an allow-list of only these apps have refused this call?
    pub allow: Option<Vec<String>>,
    /// `--shadow-deny a,b`: would a deny-list with these apps have refused this call?
    pub deny: Vec<String>,
}

impl ShadowConfig {
    pub fn is_off(&self) -> bool { *self == Self::default() }
}

/// The rules a hit can name, in the order a report lists them.
pub const RULES: [&str; 5] = ["risky", "taint", "taint_risky", "allow", "deny"];

/// One thing a stricter rule would have refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowHit {
    pub rule: &'static str,
    pub app: String,
    pub what: String,
}

impl ShadowHit {
    /// The audit record's detail: `rule: what`.
    pub fn detail(&self) -> String { format!("{}: {}", self.rule, self.what) }
}

/// A few words for the kind of action, without ids or text.
pub(crate) fn action_verb(a: &Action) -> &'static str {
    match a {
        Action::Click(_) => "press an element",
        Action::AppendText(..) => "append text",
        Action::SetValue(..) => "set a value",
        Action::Perform(..) => "perform an action on an element",
        Action::TypeText(_) => "type text",
        Action::TypeSecret { .. } => "type a secret", // r4.5 secrets: a cross-app action, like type_text
        Action::Key(_) => "press a key",
        Action::Launch { .. } => "launch",
        Action::Activate => "bring to the front",
        Action::Quit => "quit", // zoom and quit_app
        Action::Menu { .. } => "choose a menu item",
        Action::Undo => "undo",
        Action::Pointer(_) => "use the pointer",
        Action::Window { .. } => "change a window", // wave3/windows
    }
}

/// What turning each rule on would be, for a report.
fn turn_on(rule: &str) -> &'static str {
    match rule {
        "risky" => "--risky deny",
        "taint" => "--taint-guard enforce",
        "taint_risky" => "--taint-guard enforce (its raised risky gate)",
        "allow" => "an --allow list of the apps you named",
        "deny" => "a --deny list of the apps you named",
        _ => "",
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RuleCount {
    total: u64,
    /// What it would have blocked, with how often.
    what: BTreeMap<String, u64>,
}

/// A summary of the `shadow` events in an audit log: counts by rule, and the most frequent things each
/// rule would have blocked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShadowReport {
    /// Calls the log records (`act`, `tree`, `capability`), for scale.
    pub calls: u64,
    /// `shadow` events.
    pub hits: u64,
    by_rule: BTreeMap<String, RuleCount>,
    sessions: std::collections::BTreeSet<String>,
}

/// How many distinct examples a report shows per rule.
const EXAMPLES: usize = 5;

impl ShadowReport {
    pub fn from_records<'a>(records: impl IntoIterator<Item = &'a AuditRecord>) -> Self {
        let mut r = Self::default();
        for rec in records {
            match rec.event.as_str() {
                "act" | "tree" | "capability" => r.calls += 1,
                "shadow" => {
                    r.hits += 1;
                    r.sessions.insert(rec.session.clone());
                    let detail = rec.detail.as_deref().unwrap_or("");
                    let (rule, what) = detail.split_once(": ").unwrap_or((detail, ""));
                    let c = r.by_rule.entry(rule.to_string()).or_default();
                    c.total += 1;
                    *c.what.entry(what.to_string()).or_default() += 1;
                }
                _ => {}
            }
        }
        r
    }

    /// Hits for one rule.
    pub fn count(&self, rule: &str) -> u64 { self.by_rule.get(rule).map_or(0, |c| c.total) }

    /// Text for the person: counts by rule, then what each would have blocked.
    pub fn render(&self) -> String {
        if self.hits == 0 {
            return format!("shadow report: no rule would have blocked anything in {} logged calls (or no shadow rule was on: see --shadow-risky, --shadow-taint, --shadow-allow, --shadow-deny)\n", self.calls);
        }
        let mut out = format!(
            "shadow report: {} would-have-blocked event(s) in {} session(s), against {} logged calls. Nothing was blocked: these rules were previews.\n",
            self.hits, self.sessions.len(), self.calls
        );
        let mut rules: Vec<(&String, &RuleCount)> = self.by_rule.iter().collect();
        rules.sort_by(|a, b| {
            let rank = |r: &str| RULES.iter().position(|x| *x == r).unwrap_or(RULES.len());
            rank(a.0).cmp(&rank(b.0)).then(a.0.cmp(b.0))
        });
        for (rule, c) in rules {
            let on = turn_on(rule);
            out.push_str(&format!("\n{rule}: {} {}{}\n", c.total, if c.total == 1 { "time" } else { "times" }, if on.is_empty() { String::new() } else { format!(" (turning on {on} would have blocked these)") }));
            let mut what: Vec<(&String, &u64)> = c.what.iter().collect();
            what.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            for (w, n) in what.iter().take(EXAMPLES) { out.push_str(&format!("  {n:>4} x {w}\n")); }
            if what.len() > EXAMPLES { out.push_str(&format!("       (+{} other kinds)\n", what.len() - EXAMPLES)); }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(event: &str, session: &str, detail: Option<&str>) -> AuditRecord {
        AuditRecord { seq: 1, ts_ms: 0, session: session.into(), event: event.into(), app: None, detail: detail.map(String::from), result: "ok".into(), prev: None }
    }

    #[test]
    fn a_hit_reads_rule_colon_what() {
        let h = ShadowHit { rule: "risky", app: "Mail".into(), what: "press \"Send\" in Mail".into() };
        assert_eq!(h.detail(), "risky: press \"Send\" in Mail");
    }

    #[test]
    fn the_report_counts_by_rule_and_ranks_what_would_have_been_blocked() {
        let recs = vec![
            rec("act", "a", None), rec("act", "a", None), rec("tree", "a", None), rec("capability", "b", None), rec("session.open", "a", None),
            rec("shadow", "a", Some("risky: press \"Send\" in Mail")),
            rec("shadow", "a", Some("risky: press \"Send\" in Mail")),
            rec("shadow", "b", Some("risky: press \"Delete\" in Mail")),
            rec("shadow", "b", Some("taint: type text in Terminal after reading Mail")),
        ];
        let r = ShadowReport::from_records(&recs);
        assert_eq!((r.calls, r.hits, r.count("risky"), r.count("taint"), r.count("allow")), (4, 4, 3, 1, 0));
        let t = r.render();
        assert!(t.contains("4 would-have-blocked event(s) in 2 session(s), against 4 logged calls"), "{t}");
        assert!(t.contains("risky: 3 times (turning on --risky deny would have blocked these)"), "{t}");
        assert!(t.contains("   2 x press \"Send\" in Mail") && t.contains("   1 x press \"Delete\" in Mail"), "{t}");
        assert!(t.contains("taint: 1 time ") && t.contains("--taint-guard enforce"), "{t}");
        assert!(t.find("\nrisky:").unwrap() < t.find("\ntaint:").unwrap(), "rules are listed in a fixed order");
        assert!(t.contains("Nothing was blocked"), "{t}");
    }

    #[test]
    fn an_empty_report_says_nothing_would_have_been_blocked() {
        let t = ShadowReport::from_records(&[rec("act", "a", None)]).render();
        assert!(t.contains("no rule would have blocked anything in 1 logged calls"), "{t}");
    }

    #[test]
    fn a_long_tail_of_kinds_is_summarised_not_listed() {
        let recs: Vec<AuditRecord> = (0..9).map(|i| rec("shadow", "a", Some(&format!("risky: press \"Send {i}\" in Mail")))).collect();
        let t = ShadowReport::from_records(&recs).render();
        assert!(t.contains("(+4 other kinds)"), "{t}");
        assert_eq!(t.matches(" x press").count(), EXAMPLES);
    }

    #[test]
    fn a_shadow_record_without_a_rule_is_counted_under_what_it_says() {
        let r = ShadowReport::from_records(&[rec("shadow", "a", None)]);
        assert_eq!((r.hits, r.count("")), (1, 1));
    }

    #[test]
    fn config_is_off_by_default() {
        assert!(ShadowConfig::default().is_off());
        assert!(!ShadowConfig { risky: true, ..Default::default() }.is_off());
        assert!(!ShadowConfig { allow: Some(vec![]), ..Default::default() }.is_off());
    }

    #[test]
    fn every_action_has_a_verb_without_ids_or_text() {
        use crate::{ElementId, Verb};
        let id = || ElementId("0.9".into());
        for a in [Action::Click(id()), Action::AppendText(id(), "secret".into()), Action::SetValue(id(), "secret".into()), Action::Perform(id(), Verb::Focus),
                  Action::TypeText("secret".into()), Action::Key("return".into()), Action::Launch { activate: false }, Action::Activate, Action::Quit,
                  Action::Menu { path: vec!["secret".into()] }, Action::Undo] {
            let v = action_verb(&a);
            assert!(!v.contains("secret") && !v.contains("0.9"), "{v}");
        }
    }
}
