/// App-level policy. Fails closed: a broken policy blocks everything, a deny
/// entry always wins, and a present allow-list blocks everything not on it.
/// (Site rules and per-session grants arrive with sessions in M2b.)
#[derive(Debug, Clone)]
pub struct Policy {
    rules: Option<Rules>,
}

#[derive(Debug, Clone)]
struct Rules {
    allow: Option<Vec<String>>,
    deny: Vec<String>,
}

impl Policy {
    /// Blocks everything. Use when policy config could not be loaded.
    pub fn broken() -> Self { Self { rules: None } }

    /// Allow every app except those in `deny`.
    pub fn deny(deny: Vec<String>) -> Self { Self::new(None, deny) }

    /// Allow only the apps in `allow`.
    pub fn allow_only(allow: Vec<String>) -> Self { Self::new(Some(allow), vec![]) }

    pub fn new(allow: Option<Vec<String>>, deny: Vec<String>) -> Self {
        Self { rules: Some(Rules { allow, deny }) }
    }

    pub fn allows(&self, app: &str) -> bool { self.allows_names(&[app], &[app]) }

    /// Policy for one app known by several names. A deny is checked against ALL of `deny_against`
    /// (every name the app goes by, so a deny written with its display name also stops access by its
    /// process name). An allow-list is checked against `allow_against` only: the name asked for and the
    /// app's own name, never an outer app's or a helper's, so an allow does not reach further than the
    /// user wrote. Denying is generous and allowing is strict: both fail closed.
    pub fn allows_names(&self, deny_against: &[&str], allow_against: &[&str]) -> bool {
        let Some(r) = &self.rules else { return false };
        if deny_against.iter().any(|n| r.deny.iter().any(|a| a == n)) {
            return false;
        }
        match &r.allow {
            None => true,
            Some(list) => allow_against.iter().any(|n| list.iter().any(|a| a == n)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> { v.iter().map(|x| x.to_string()).collect() }

    #[test]
    fn broken_policy_blocks_all() {
        assert!(!Policy::broken().allows("Notes"));
    }

    #[test]
    fn deny_list_blocks_only_listed() {
        let p = Policy::deny(s(&["Mail"]));
        assert!(!p.allows("Mail") && p.allows("Notes"));
    }

    #[test]
    fn allow_list_blocks_everything_else() {
        let p = Policy::allow_only(s(&["TextEdit"]));
        assert!(p.allows("TextEdit") && !p.allows("Mail"));
    }

    #[test]
    fn deny_beats_allow() {
        let p = Policy::new(Some(s(&["Mail", "Notes"])), s(&["Mail"]));
        assert!(!p.allows("Mail") && p.allows("Notes"));
    }

    #[test]
    fn a_deny_on_any_name_wins_and_an_allow_only_reaches_the_name_asked_and_the_apps_own() {
        let p = Policy::deny(s(&["Microsoft Teams"]));
        assert!(!p.allows_names(&["MSTeams", "Microsoft Teams"], &["MSTeams", "Microsoft Teams"]), "denied by display name, reached by process name");
        assert!(p.allows_names(&["Notes"], &["Notes"]));
        let a = Policy::allow_only(s(&["Zen"]));
        assert!(a.allows_names(&["zen", "Zen"], &["zen", "Zen"]), "allowed by its own bundle name");
        assert!(!a.allows_names(&["zen"], &["zen"]));
        // an outer app's name is a deny alias but not an allow: a helper inside Zen.app is not Zen
        assert!(!a.allows_names(&["Zen Helper", "Zen", "Zen Helper"], &["Zen Helper", "Zen Helper"]));
        assert!(!Policy::broken().allows_names(&["x"], &["x"]));
        let both = Policy::new(Some(s(&["Zen"])), s(&["zen"]));
        assert!(!both.allows_names(&["zen", "Zen"], &["zen", "Zen"]), "deny beats allow across names");
    }

    #[test]
    fn empty_allow_list_blocks_all() {
        assert!(!Policy::allow_only(vec![]).allows("Notes"));
    }
}
