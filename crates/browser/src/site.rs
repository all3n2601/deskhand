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

/// Extract the lower-case host of an `http`/`https` URL. `None` for anything else, and for
/// anything odd enough that two parsers could disagree about the host (control characters,
/// spaces, empty or non-hostname characters). Backslash ends the authority, as browsers treat it as `/`.
pub fn host_of(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    if rest.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let authority = rest.split(['/', '\\', '?', '#']).next()?;
    let hostport = authority.rsplit('@').next()?; // anything before the last '@' is userinfo
    let host = if let Some(v6) = hostport.strip_prefix('[') {
        let end = v6.find(']')?;
        return Some(format!("[{}]", v6[..end].to_ascii_lowercase()));
    } else {
        // strip a numeric port
        match hostport.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => h,
            Some(_) => return None,
            None => hostport,
        }
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let ok = !host.is_empty()
        && !host.starts_with(['.', '-'])
        && host.split('.').all(|l| !l.is_empty())
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    if !ok || (ends_in_number(&host) && !is_plain_ipv4(&host)) {
        return None;
    }
    Some(host)
}

/// A browser reads a host whose last label is a number (`2130706433`, `127.1`, `0x7f.1`) as an IPv4
/// address and turns it into `a.b.c.d`; a policy that compares the text would then see a different name
/// from the one the browser connects to.
fn ends_in_number(host: &str) -> bool {
    let last = host.rsplit('.').next().unwrap_or("");
    let hex = last.strip_prefix("0x").or_else(|| last.strip_prefix("0X"));
    last.bytes().all(|b| b.is_ascii_digit()) || hex.is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Exactly four decimal parts, 0 to 255, no leading zeros (`010` is octal to a browser): the one spelling
/// that means the same to us and to the browser.
fn is_plain_ipv4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4 && parts.iter().all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()) && (*p == "0" || !p.starts_with('0')) && p.parse::<u16>().is_ok_and(|n| n <= 255))
}

fn matches(host: &str, entry: &str) -> bool {
    host == entry || host.strip_suffix(entry).is_some_and(|p| p.ends_with('.'))
}

fn normalize(entries: Vec<String>) -> Vec<String> {
    entries.into_iter().map(|e| e.trim().trim_start_matches("*.").trim_end_matches('.').to_ascii_lowercase()).filter(|e| !e.is_empty()).collect()
}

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
    fn hosts_are_extracted_the_way_a_browser_would() {
        let h = |u: &str| host_of(u);
        assert_eq!(h("https://Example.COM/path?q=1#f"), Some("example.com".into()));
        assert_eq!(h("http://example.com:8080/"), Some("example.com".into()));
        assert_eq!(h("https://example.com"), Some("example.com".into()));
        assert_eq!(h("https://example.com./"), Some("example.com".into()), "trailing dot is the same host");
        assert_eq!(h("https://user:pw@example.com/"), Some("example.com".into()));
        assert_eq!(h("https://good.com@evil.com/"), Some("evil.com".into()), "userinfo is not the host");
        assert_eq!(h("https://good.com\\@evil.com/"), Some("good.com".into()), "a backslash ends the authority, as in browsers");
        assert_eq!(h("https://good.com?@evil.com/"), Some("good.com".into()));
        assert_eq!(h("https://good.com#@evil.com/"), Some("good.com".into()));
        assert_eq!(h("http://127.0.0.1:8765/page.html"), Some("127.0.0.1".into()));
        assert_eq!(h("http://[::1]:3000/"), Some("[::1]".into()));
    }

    #[test]
    fn anything_ambiguous_or_non_web_has_no_host() {
        for u in ["", "file:///etc/passwd", "chrome://settings", "about:blank", "data:text/html,hi", "javascript:alert(1)",
                  "chrome-extension://abc/page.html", "ftp://example.com/", "https://", "https:///x", "https://exa mple.com/",
                  "https://example.com\n.evil.com/", "https://exam\u{0}ple.com/", "https://-bad.com/", "https://a..b/",
                  "https://example.com:port/", "https://ex_ample.com/", "https://exämple.com/", "HTTPS://example.com/"] {
            assert_eq!(host_of(u), None, "{u:?}");
        }
    }

    #[test]
    fn hosts_a_browser_would_read_as_an_ip_address_must_be_spelled_plainly() {
        let h = |u: &str| host_of(u);
        assert_eq!(h("http://127.0.0.1/"), Some("127.0.0.1".into()));
        assert_eq!(h("http://255.255.255.255:80/"), Some("255.255.255.255".into()));
        for u in ["http://2130706433/", "http://127.1/", "http://0x7f.0.0.1/", "http://0x7f000001/", "http://017700000001/", "http://127.0.0.01/",
                  "http://256.1.1.1/", "http://1.2.3/", "http://1.2.3.4.5/", "http://example.123/", "http://a.0x1/"] {
            assert_eq!(h(u), None, "{u}: a browser would connect to a different name than the text says");
        }
        assert_eq!(h("http://1.2.3.4./"), Some("1.2.3.4".into()), "trailing dot");
        assert_eq!(h("http://123.example.com/"), Some("123.example.com".into()), "a number that is not the last label is a name");
        assert_eq!(h("http://x1.2/"), None);
    }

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
