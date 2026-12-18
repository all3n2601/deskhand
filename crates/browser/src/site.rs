//! Which websites an agent may see and act on. The browser is the one place where a single
//! "app" contains your bank, your mail and a throwaway form, so app-level policy is not enough.
//!
//! Fails closed: a URL we cannot parse as plain http(s) is never allowed, a deny entry always
//! wins, and the default policy allows nothing.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SitePolicy {
    allow: Option<Vec<String>>, // None = every http(s) site
    deny: Vec<String>,
}

pub use deskhand_core::sites::host_of;
use deskhand_core::sites::{host_matches as matches, normalize_sites as normalize};

impl SitePolicy {
    /// Allow exactly these sites (and their subdomains), minus anything in `deny`.
    pub fn new(allow: Option<Vec<String>>, deny: Vec<String>) -> Self {
        Self { allow: allow.map(normalize), deny: normalize(deny) }
    }

    /// Every http(s) site. An explicit, loud opt-in; never the default.
    pub fn allow_all() -> Self { Self { allow: None, deny: vec![] } }

    /// Nothing. This is `Default`.
    pub fn block_all() -> Self { Self { allow: Some(vec![]), deny: vec![] } }

    pub fn allows_url(&self, url: &str) -> bool {
        let Some(host) = host_of(url) else { return false };
        if self.deny.iter().any(|d| matches(&host, d)) {
            return false;
        }
        match &self.allow {
            None => true,
            Some(list) => list.iter().any(|a| matches(&host, a)),
        }
    }
}

impl Default for SitePolicy {
    fn default() -> Self { Self::block_all() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deny_entry_for_an_address_cannot_be_dodged_by_another_spelling() {
        let p = SitePolicy::new(None, vec!["127.0.0.1".into()]);
        assert!(!p.allows_url("http://127.0.0.1/"));
        for u in ["http://2130706433/", "http://0x7f.1/", "http://127.1/", "http://0177.0.0.1/"] {
            assert!(!p.allows_url(u), "{u}");
        }
    }

    #[test]
    fn look_alike_hosts_never_match_an_allowed_site() {
        let p = SitePolicy::new(Some(vec!["example.com".into()]), vec![]);
        for u in [
            "https://example.com.evil.net/",            // the allowed name is only a prefix
            "https://evil.net/example.com",             // ... or only in the path
            "https://evil.net?example.com",
            "https://evil.net#.example.com/",
            "https://example.com@evil.net/",            // userinfo that looks like the host
            "https://example.com:443@evil.net/",
            "https://example.com:pw@evil.net:8443/x",
            "https://example.com%2f@evil.net/",
            "https://xn--exmple-cua.com/",              // punycode look-alike (xn-- label)
            "https://example.com.xn--p1ai/",
            "https://exampIe.com/",                     // capital i for l
            "https://example-com.evil.net/",
            "https://exampleXcom/",
            "https://evil.net\\@example.com/",
        ] {
            assert!(!p.allows_url(u), "{u} must not match example.com");
        }
        for u in [
            "https://example.com/",
            "https://example.com:8443/x",
            "https://example.com./",                    // trailing dot is the same host
            "https://EXAMPLE.com/",
            "https://login:pw@example.com/",            // userinfo in front of the real host
            "https://sub.example.com/",
            "https://example.com?x=@evil.net",
            "https://example.com#@evil.net",
            "https://example.com\\@evil.net/",          // a browser ends the host at the backslash
            "https://example.com\\.evil.net/",          // ... so this is example.com with a odd path
            "https://example.com./.evil.net@evil.net/",  // the '@' is in the path
        ] {
            assert!(p.allows_url(u), "{u} is example.com");
        }
    }

    #[test]
    fn allow_matches_the_site_and_its_subdomains_only() {
        let p = SitePolicy::new(Some(vec!["example.com".into()]), vec![]);
        assert!(p.allows_url("https://example.com/"));
        assert!(p.allows_url("https://www.example.com/x"));
        assert!(p.allows_url("https://a.b.example.com/"));
        assert!(!p.allows_url("https://notexample.com/"), "a suffix is not a subdomain");
        assert!(!p.allows_url("https://example.com.evil.com/"));
        assert!(!p.allows_url("https://evil.com/?u=example.com"));
        assert!(!p.allows_url("https://good.com@example.org/"));
        assert!(p.allows_url("https://example.org@example.com/"), "the real host is example.com");
    }

    #[test]
    fn deny_wins_and_defaults_fail_closed() {
        let p = SitePolicy::new(Some(vec!["example.com".into()]), vec!["bank.example.com".into()]);
        assert!(p.allows_url("https://www.example.com/"));
        assert!(!p.allows_url("https://bank.example.com/"));
        assert!(!p.allows_url("https://login.bank.example.com/"));
        assert!(!SitePolicy::default().allows_url("https://example.com/"));
        assert!(!SitePolicy::new(Some(vec![]), vec![]).allows_url("https://example.com/"));
        let all = SitePolicy::allow_all();
        assert!(all.allows_url("https://anything.test/"));
        assert!(!all.allows_url("file:///etc/passwd"), "even allow-all means http(s) only");
        assert!(!SitePolicy::new(None, vec!["evil.com".into()]).allows_url("https://evil.com/"));
    }

    #[test]
    fn entries_are_normalized() {
        let p = SitePolicy::new(Some(vec!["  *.Example.COM. ".into(), "".into()]), vec![]);
        assert!(p.allows_url("https://example.com/") && p.allows_url("https://x.example.com/"));
        assert!(!p.allows_url("https://other.com/"));
    }
}
