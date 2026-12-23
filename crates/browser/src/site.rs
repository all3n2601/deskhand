//! Which websites an agent may see and act on. The browser is the one place where a single
//! "app" contains your bank, your mail and a throwaway form, so app-level policy is not enough.
//!
//! Fails closed: a URL we cannot parse as plain http(s) is never allowed, a deny entry always
//! wins, the default policy allows nothing, and this machine and the local network (loopback, `localhost`,
//! `0.0.0.0`, private ranges, link-local and cloud metadata addresses) are blocked even when every site is
//! allowed, unless the person who starts the daemon opts in with `--allow-private-network`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SitePolicy {
    allow: Option<Vec<String>>, // None = every http(s) site
    deny: Vec<String>,
    /// `--allow-private-network`: this machine and the local network are sites like any other (still subject to the lists).
    private: bool,
}

pub use deskhand_core::sites::host_of;
use deskhand_core::sites::{clean_entry, host_matches as matches, normalize_site_entry, normalize_sites as normalize, private_network, same_machine};

impl SitePolicy {
    /// Allow exactly these sites (and their subdomains), minus anything in `deny`. This machine and the local network are
    /// never among them (see `with_private_network`).
    pub fn new(allow: Option<Vec<String>>, deny: Vec<String>) -> Self {
        Self { allow: allow.map(normalize), deny: normalize(deny), private: false }
    }

    /// Like `new`, but an entry that is not a host name or address (`https://bank.example`, `bank.example:8443`,
    /// `127.1`, a path) is an error naming it, since such an entry can never equal a host and a deny entry that
    /// quietly denies nothing is worse than no start. An allow entry that names this machine or the local network
    /// is an error too, since the policy would never let it match (see `try_with`).
    pub fn try_new(allow: Option<Vec<String>>, deny: Vec<String>) -> Result<Self, String> { Self::try_with(allow, deny, false) }

    /// `try_new` with the private-network switch (`--allow-private-network`) decided: with it off, an allow entry for the
    /// private network is an error that says to turn it on; with it on, such an entry is what lets the agent reach it. What the
    /// daemon uses for `--allow-sites`, `--allow-all-sites` (`allow` `None`), `--deny-sites` and `--allow-private-network`.
    pub fn try_with(allow: Option<Vec<String>>, deny: Vec<String>, private: bool) -> Result<Self, String> {
        let check = |list: &[String], which: &str| -> Result<Vec<String>, String> {
            let mut hosts = vec![];
            for e in list.iter().map(|e| clean_entry(e)).filter(|e| !e.is_empty()) {
                hosts.push(normalize_site_entry(&e).map_err(|why| format!("--{which}-sites: {why}"))?);
            }
            Ok(hosts)
        };
        for host in check(allow.as_deref().unwrap_or(&[]), "allow")? {
            if !private {
                if let Some(kind) = private_network(&host) {
                    return Err(format!("--allow-sites: {host:?} is {}, which no agent may reach unless the daemon is started with --allow-private-network (it is blocked even under --allow-all-sites)", kind.describe()));
                }
            }
        }
        check(&deny, "deny")?;
        Ok(Self::new(allow, deny).with_private_network(private))
    }

    /// Every http(s) site on the public internet. An explicit, loud opt-in; never the default.
    pub fn allow_all() -> Self { Self { allow: None, deny: vec![], private: false } }

    /// Nothing. This is `Default`.
    pub fn block_all() -> Self { Self { allow: Some(vec![]), deny: vec![], private: false } }

    /// Let this machine and the local network be sites like any other: loopback, `localhost`, `0.0.0.0`, `[::]`, the private
    /// ranges, link-local and cloud metadata addresses, and names only a local resolver answers. Off in every constructor.
    /// It opens nothing by itself (an allow list still names the sites) and a deny entry still wins.
    pub fn with_private_network(mut self, on: bool) -> Self { self.private = on; self }

    /// Whether this policy lets the agent reach this machine and the local network at all.
    pub fn allows_private_network(&self) -> bool { self.private }

    pub fn allows_url(&self, url: &str) -> bool {
        let Some(host) = host_of(url) else { return false };
        if !self.private && private_network(&host).is_some() {
            return false;
        }
        // a deny entry for this machine is a deny entry for every name it has: `localhost`, `127.0.0.2`, `0.0.0.0`, `[::1]`
        if self.deny.iter().any(|d| matches(&host, d) || same_machine(&host, d)) {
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

    /// Every way a browser reaches this machine, the local network or a metadata service by an address in the URL itself.
    const PRIVATE_URLS: &[&str] = &[
        "http://127.0.0.1/", "http://127.0.0.2:8080/x", "http://localhost/", "http://LOCALHOST./", "http://app.localhost:3000/", "http://0.0.0.0/", "http://[::]/", "http://[::1]/", "http://[0:0:0:0:0:0:0:1]/",
        "http://[::ffff:127.0.0.1]/", "http://[::ffff:7f00:1]/", "http://[::7f00:1]/", "http://[64:ff9b::7f00:1]/", "http://[2002:7f00:1::]/",
        "http://169.254.169.254/latest/meta-data/", "http://[::ffff:169.254.169.254]/", "http://[fe80::1]/", "http://metadata.google.internal/computeMetadata/v1/",
        "http://10.0.0.1/", "http://172.16.0.1/", "http://192.168.1.1/admin", "http://100.64.0.1/", "http://[fd00::1]/", "http://printer.local/", "http://router/", "http://localtest.me:3000/", "http://app.lvh.me/", "http://10-0-0-1.nip.io/", "http://a.169.254.169.254.sslip.io/", "https://u:p@192.168.0.1:8443/",
    ];

    #[test]
    fn the_private_network_is_blocked_even_when_every_site_is_allowed() {
        let p = SitePolicy::allow_all();
        for u in PRIVATE_URLS { assert!(!p.allows_url(u), "{u}"); }
        for u in ["https://example.com/", "http://8.8.8.8/", "https://[2606:4700:4700::1111]/", "http://172.32.0.1/", "http://localhost.example.com/", "http://a.test/"] { assert!(p.allows_url(u), "{u}"); }
    }

    #[test]
    fn an_allow_list_does_not_open_the_private_network_either() {
        let p = SitePolicy::new(Some(vec!["127.0.0.1".into(), "localhost".into(), "10.0.0.5".into(), "printer.local".into(), "example.com".into()]), vec![]);
        for u in ["http://127.0.0.1/", "http://localhost:3000/", "http://10.0.0.5/", "http://printer.local/"] { assert!(!p.allows_url(u), "{u}"); }
        assert!(p.allows_url("https://example.com/"));
    }

    #[test]
    fn the_flag_opens_the_private_network_and_a_deny_entry_still_wins() {
        let p = SitePolicy::allow_all().with_private_network(true);
        for u in PRIVATE_URLS { assert!(p.allows_url(u), "{u}"); }
        let p = SitePolicy::new(Some(vec!["10.0.0.5".into(), "localhost".into()]), vec!["10.0.0.5".into()]).with_private_network(true);
        assert!(!p.allows_url("http://10.0.0.5/") && p.allows_url("http://localhost/") && !p.allows_url("http://10.0.0.6/"), "an allow list still names what is allowed");
        assert!(!SitePolicy::block_all().with_private_network(true).allows_url("http://localhost/"), "the flag opens nothing by itself");
    }

    #[test]
    fn a_deny_entry_for_this_machine_denies_every_name_for_it() {
        for entry in ["127.0.0.1", "localhost", "[::1]", "0.0.0.0", "[::]", "127.9.9.9", "dev.localhost"] {
            let p = SitePolicy::new(None, vec![entry.into()]).with_private_network(true);
            for u in ["http://127.0.0.1/", "http://127.0.0.2/", "http://localhost/", "http://x.localhost/", "http://[::1]/", "http://0.0.0.0/", "http://[::]/", "http://[::ffff:7f00:1]/", "http://0177.0.0.1/"] {
                assert!(!p.allows_url(u), "denying {entry} must deny {u}");
            }
            for u in ["https://example.com/", "http://10.0.0.1/", "http://169.254.169.254/", "http://printer.local/"] { assert!(p.allows_url(u), "denying {entry} is not denying {u}"); }
        }
        // two private addresses that are not the same machine stay two entries
        let p = SitePolicy::new(None, vec!["10.0.0.1".into()]).with_private_network(true);
        assert!(!p.allows_url("http://10.0.0.1/") && p.allows_url("http://10.0.0.2/"));
    }

    #[test]
    fn an_allow_entry_is_exact_and_never_widened_to_the_other_names_of_the_machine() {
        let p = SitePolicy::new(Some(vec!["127.0.0.1".into()]), vec![]).with_private_network(true);
        assert!(p.allows_url("http://127.0.0.1/") && !p.allows_url("http://localhost/") && !p.allows_url("http://127.0.0.2/") && !p.allows_url("http://[::1]/"));
    }

    #[test]
    fn an_allow_entry_for_the_private_network_without_the_flag_stops_the_start_and_says_what_to_do() {
        for entry in ["127.0.0.1", "localhost", "[::1]", "10.1.2.3", "192.168.0.0", "169.254.169.254", "printer.local", "*.localhost", "router"] {
            let err = SitePolicy::try_with(Some(vec![entry.into()]), vec![], false).unwrap_err();
            assert!(err.contains("--allow-private-network") && err.contains("--allow-sites") && err.contains(&clean_entry(entry)), "{entry}: {err}");
            assert!(SitePolicy::try_with(Some(vec![entry.into()]), vec![], true).is_ok(), "{entry}");
            assert!(SitePolicy::try_new(Some(vec![entry.into()]), vec![]).is_err(), "try_new is the one without the flag: {entry}");
        }
        // a deny entry for it is always fine (and the way to say "not this one" with the flag on), as are public entries
        assert!(SitePolicy::try_with(Some(vec!["example.com".into()]), vec!["127.0.0.1".into(), "localhost".into()], false).is_ok());
        assert!(SitePolicy::try_with(None, vec!["127.0.0.1".into()], false).is_ok());
    }

    #[test]
    fn allow_all_with_a_deny_list_keeps_the_deny_list() {
        let p = SitePolicy::try_with(None, vec!["bank.example".into()], false).unwrap();
        assert!(!p.allows_url("https://bank.example/") && !p.allows_url("https://www.bank.example/") && p.allows_url("https://example.com/") && !p.allows_url("http://localhost/"));
    }

    #[test]
    fn the_default_policy_and_the_private_flag_are_off() {
        assert!(!SitePolicy::default().allows_url("https://example.com/"));
        assert!(!SitePolicy::default().allows_private_network() && !SitePolicy::allow_all().allows_private_network() && SitePolicy::allow_all().with_private_network(true).allows_private_network());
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

    /// Every way found to write the same host as a deny entry in a URL. All of them must be refused, whether the
    /// deny entry was written one way or another.
    #[test]
    fn a_deny_entry_cannot_be_dodged_by_another_spelling_of_the_same_host() {
        // (deny entry, spellings of the address a browser would connect to that host by)
        let table: &[(&str, &[&str])] = &[
            ("[::1]", &[
                "http://[::1]/", "http://[0:0:0:0:0:0:0:1]/", "http://[0000:0000:0000:0000:0000:0000:0000:0001]/",
                "http://[0::1]/", "http://[::0001]/", "http://[0:0:0:0:0:0:0:1]:8080/x", "http://u:p@[::1]/",
                "http://[::1]:80/", "https://[::1]?q", "https://[::1]#f", "http://[::1]\\x",
            ]),
            ("[0:0:0:0:0:0:0:1]", &["http://[::1]/", "http://[0::1]/", "http://[::0:1]/"]),
            ("[2001:db8::1]", &["http://[2001:DB8::1]/", "http://[2001:0db8:0:0:0:0:0:1]/", "http://[2001:db8:0:0:0:0:0:1]/", "http://[2001:db8::0:1]/"]),
            ("127.0.0.1", &[
                "http://127.0.0.1/", "http://[::ffff:127.0.0.1]/", "http://[::ffff:7f00:1]/", "http://[::FFFF:7F00:1]/",
                "http://[0:0:0:0:0:ffff:7f00:1]/", "http://[0:0:0:0:0:ffff:127.0.0.1]/", "http://[::ffff:7f00:0001]:8080/",
                "http://127.0.0.1./", "http://u@127.0.0.1/", "http://127.0.0.1:80/",
            ]),
            ("[::ffff:127.0.0.1]", &["http://127.0.0.1/", "http://[::ffff:7f00:1]/"]),
            ("169.254.169.254", &["http://[::ffff:a9fe:a9fe]/", "http://[::ffff:169.254.169.254]/", "http://169.254.169.254./latest/meta-data"]),
            ("example.com", &[
                "http://example.com/", "http://EXAMPLE.com/", "http://example.com./", "http://sub.Example.COM./", "http://allowed.com@example.com/",
                "http://example.com:80/", "http://example.com:443@example.com/", "http://x:y@example.com:8080/", "http://example.com\\evil",
                "http://evil.net%2f@example.com/", "http://xn--e1afmkfd.example.com/",
            ]),
        ];
        let mut failures = vec![];
        for (entry, urls) in table {
            let p = SitePolicy::new(None, vec![(*entry).into()]);
            for u in *urls {
                if p.allows_url(u) { failures.push(format!("deny {entry} let {u} through")); }
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    /// A URL the policy cannot read as one host is never allowed, whatever the lists say: a deny list cannot
    /// name what it cannot parse, so the only safe answer is no.
    #[test]
    fn a_url_that_two_parsers_could_read_differently_is_refused_even_under_allow_all() {
        let all = SitePolicy::allow_all();
        for u in [
            "http://[::1]evil.com/", "http://[::1]x/", "http://[::1]:/", "http://[::1]:99999/", "http://[::1]:80x/", "http://[::1/", "http://[::1]]/",
            "http://[[::1]]/", "http://[]/", "http://[:]/", "http://[::1%25eth0]/", "http://[::1%eth0]/", "http://[fe80::1%25en0]/",
            "http://[::g]/", "http://[1:2:3:4:5:6:7:8:9]/", "http://[1:2:3]/", "http://[:::1]/", "http://[1::2::3]/", "http://[::ffff:127.0.0.1.5]/",
            "http://[::ffff:127.000.000.001]/", "http://[::ffff:0x7f.0.0.1]/", "http://[::ffff:127.1]/", "http://[v1.fe80::1]/", "http://[::1@evil]/",
            "http://[example.com]/", "http://[::1 ]/", "http://[ ::1]/", "http://[\u{ff1a}\u{ff1a}1]/",
            "http://::1/", "http://::1:80/", "http://1::/", "http://example.com:99999/", "http://example.com:65536/", "http://example.com:/",
            "http://example.com:80:80/", "http://example.com../", "http://example.com.../", "http://./", "http://../",
            "http://exa%6dple.com/", "http://example%2ecom/", "http://example.com%2f.evil.net/", "http://%65xample.com/", "http://example.com%00/",
            "http://example.com%/", "http://ex%41mple.com/",
            "http://ex\u{e4}mple.com/", "http://\u{ff45}xample.com/", "http://example\u{ff0e}com/", "http://example\u{3002}com/", "http://example\u{ad}.com/",
            "http://example.com\u{200b}/", "http://\u{0435}xample.com/", "http://exam\tple.com/", "http://exam\nple.com/", "http://exam\rple.com/",
            "http://exa mple.com/", "http:///example.com/", "http:////example.com/", "http:\\\\example.com/", "http:/example.com/", "http:example.com/",
            "HTTP://example.com/", "Http://example.com/", " http://example.com/", "http ://example.com/",
            "http://2130706433/", "http://0x7f000001/", "http://0177.0.0.1/", "http://127.1/", "http://127.0.1/", "http://0x7f.0.0.1/", "http://0X7F.0.0.1/",
            "http://127.0.0.0x1/", "http://1.1.1.1.1/", "http://01.1.1.1/", "http://1.1.1.256/", "http://4294967296/", "http://0/", "http://0x/", "http://0x.0x/",
            "http://00127.0.0.1/", "http://127.0.0.1.1/", "http://a.1/",
        ] {
            assert!(!all.allows_url(u), "{u:?} must not be allowed, not even by allow-all");
            assert_eq!(host_of(u), None, "{u:?}");
        }
    }

    /// An allow entry matches the host it names and nothing a browser reads differently.
    #[test]
    fn an_allow_entry_cannot_be_spoofed() {
        let p = SitePolicy::new(Some(vec!["allowed.com".into()]), vec![]);
        for u in [
            "http://allowed.com@evil.com/", "http://allowed.com:80@evil.com/", "http://allowed.com:pw@evil.com:8080/", "http://allowed.com%40evil.com/",
            "http://allowed.com%2f@evil.com/", "http://evil.com\\@allowed.com/", "http://evil.com/@allowed.com", "http://evil.com?@allowed.com", "http://evil.com#@allowed.com",
            "http://allowed.com.evil.com/", "http://allowed.com.evil.com./", "http://xallowed.com/", "http://allowed.com-evil.com/", "http://allowed.comevil.com/",
            "http://allowed.co/", "http://allowed.com\u{ff0e}evil.com/", "http://[::ffff:1.2.3.4]/", "http://evil.com:80/allowed.com",
            "http://evil.com%00.allowed.com/", "http://allowed.com%00.evil.com/", "http://allowed.com%2eevil.com/", "http://evil.com%2eallowed.com/",
            "http://evil.com.allowed.com.evil.com/", "http://allowed.com\u{200b}.evil.com/", "http://alIowed.com/", "http://allowed。com/", "http://allowed.com\t.evil.com/",
            "http://allowed.com@evil.com@evil.com/", "http://x@allowed.com@evil.com/", "http://allowed.com:80@x@evil.com:80/",
        ] {
            assert!(!p.allows_url(u), "{u:?} must not match allowed.com");
        }
        for u in [
            "http://allowed.com/", "http://ALLOWED.COM/", "http://allowed.com./", "http://www.allowed.com./", "http://a.b.allowed.com:8080/x?y#z",
            "http://evil.com@allowed.com/", "http://evil.com:pw@allowed.com:8080/", "http://x%40y@allowed.com/", "http://allowed.com\\@evil.com/",
            "http://allowed.com?@evil.com", "http://allowed.com#@evil.com",
            "http://a@b@allowed.com/", "http://evil.com@evil.com@allowed.com:81/", // the last @ ends the userinfo, as in a browser
        ] {
            assert!(p.allows_url(u), "{u:?} is allowed.com");
        }
    }

    /// Literal addresses: an allow or deny entry for one is matched against the address, never as text (a suffix rule
    /// is for names), and every spelling of the same IPv6 address is the same entry.
    #[test]
    fn address_entries_match_the_address_and_never_as_a_suffix() {
        for e in ["1", "0.1", "0.0.1", "1.1", "1]", "::1]", "0:1]"] {
            let p = SitePolicy::new(Some(vec![e.into()]), vec![]).with_private_network(true); // the address text is what is under test
            for u in ["http://127.0.0.1/", "http://10.0.0.1/", "http://1.1.1.1/", "http://[::1]/", "http://[::ffff:7f00:1]/", "http://[2001:db8::1]/"] {
                assert!(!p.allows_url(u), "allow entry {e:?} must not match {u}");
            }
        }
        // `::1.0.0.1` (IPv4-compatible) is its own address, not ::1 and not 1.0.0.1
        let p = SitePolicy::new(None, vec!["[::1]".into(), "1.0.0.1".into()]);
        assert!(p.allows_url("http://[::1.0.0.1]/") || host_of("http://[::1.0.0.1]/").is_none());
        let p = SitePolicy::new(Some(vec!["[0:0:0:0:0:0:0:1]".into(), "[2001:DB8:0:0::1]".into(), "[::ffff:10.0.0.5]".into()]), vec![]).with_private_network(true);
        assert!(p.allows_url("http://[::1]/") && p.allows_url("http://[2001:db8::1]:81/") && p.allows_url("http://10.0.0.5/"));
        assert!(!p.allows_url("http://[::2]/") && !p.allows_url("http://[2001:db8::2]/") && !p.allows_url("http://10.0.0.6/"));
        // a subdomain of an IPv4-looking name is not that IPv4 address
        let p = SitePolicy::new(None, vec!["127.0.0.1".into()]);
        assert!(!p.allows_url("http://127.0.0.1/"));
        assert!(p.allows_url("http://x.127.0.0.1.example.com/"));
        assert!(p.allows_url("http://127.0.0.1x/"), "a name whose last label is not a number is a name, a different host");
    }

    #[test]
    fn a_deny_beats_an_allow_in_every_spelling() {
        let p = SitePolicy::new(Some(vec!["example.com".into(), "[::ffff:10.0.0.5]".into()]), vec!["Internal.Example.com.".into(), "10.0.0.5".into()]);
        for u in ["http://internal.example.com/", "http://INTERNAL.example.com./", "http://a.internal.example.com/", "http://x@internal.example.com:81/", "http://10.0.0.5/", "http://[::ffff:a00:5]/", "http://[::ffff:10.0.0.5]/"] {
            assert!(!p.allows_url(u), "{u}");
        }
        assert!(p.allows_url("http://www.example.com/"));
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
    fn try_new_refuses_an_entry_that_could_never_match_a_host() {
        for bad in ["https://bank.example", "http://127.0.0.1/", "bank.example:8443", "bank.example/login", "user@bank.example", "127.1", "2130706433", "[::1", "[::1]:80", "[bank.example]", "ba_nk.example", "[::1%25eth0]"] {
            assert!(SitePolicy::try_new(None, vec![bad.into()]).is_err(), "deny {bad:?}");
            assert!(SitePolicy::try_new(Some(vec![bad.into()]), vec![]).is_err(), "allow {bad:?}");
        }
        let err = SitePolicy::try_new(Some(vec!["ok.example".into()]), vec!["https://bank.example".into()]).unwrap_err();
        assert!(err.contains("--deny-sites") && err.contains("https://bank.example"), "{err}");
        // the forms `new` has always accepted still load
        let p = SitePolicy::try_with(Some(vec!["  *.Example.COM. ".into(), "[0:0:0:0:0:0:0:1]".into(), "bücher.example".into(), "".into()]), vec!["10.0.0.1".into()], true).unwrap();
        assert!(p.allows_url("http://www.example.com/") && p.allows_url("http://[::1]/") && p.allows_url("http://xn--bcher-kva.example/"));
        assert!(!p.allows_url("http://10.0.0.1/"));
    }

    #[test]
    fn entries_are_normalized() {
        let p = SitePolicy::new(Some(vec!["  *.Example.COM. ".into(), "".into()]), vec![]);
        assert!(p.allows_url("https://example.com/") && p.allows_url("https://x.example.com/"));
        assert!(!p.allows_url("https://other.com/"));
    }
}
