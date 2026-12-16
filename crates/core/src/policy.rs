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

    pub fn allows(&self, app: &str) -> bool {
        let Some(r) = &self.rules else { return false };
        if r.deny.iter().any(|a| a == app) {
            return false;
        }
        match &r.allow {
            None => true,
            Some(list) => list.iter().any(|a| a == app),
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
    fn empty_allow_list_blocks_all() {
        assert!(!Policy::allow_only(vec![]).allows("Notes"));
    }
}
