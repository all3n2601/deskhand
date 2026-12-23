//! Web addresses as a policy sees them: the host of an `http`/`https` URL, parsed the way a browser would
//! (or not at all), and the suffix rule sites are matched by. The browser crate's site policy and the
//! engine's `ask` rules for sites both use this, so one parser decides what "the same site" means.

/// Extract the canonical, lower-case host of an `http`/`https` URL. `None` for anything else, and for
/// anything odd enough that two parsers could disagree about the host (control characters,
/// spaces, empty or non-hostname characters, a `%`, a port that is not a number up to 65535, anything after a
/// `]` but a port). Backslash ends the authority, as browsers treat it as `/`.
///
/// Canonical means one text per host, so a rule written one way matches a URL written another:
/// - a name loses one trailing dot and is lower-cased (`Example.COM.` is `example.com`; `example.com..` is no host);
/// - an IPv6 literal is parsed as an address and printed in its shortest lower-case form in brackets
///   (`[0:0:0:0:0:0:0:1]` and `[::0001]` are `[::1]`);
/// - an IPv4-mapped IPv6 literal is the IPv4 address it connects to (`[::ffff:7f00:1]` is `127.0.0.1`).
pub fn host_of(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    if rest.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let authority = rest.split(['/', '\\', '?', '#']).next()?;
    let hostport = authority.rsplit('@').next()?; // anything before the last '@' is userinfo
    let (host, _port) = split_port(hostport)?;
    if let Some(v6) = host.strip_prefix('[') {
        return canonical_v6(v6.strip_suffix(']')?);
    }
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    let ok = !host.is_empty()
        && !host.starts_with(['.', '-'])
        && host.split('.').all(|l| !l.is_empty())
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    if !ok || (ends_in_number(&host) && !is_plain_ipv4(&host)) {
        return None;
    }
    Some(host)
}

/// Split `host`, `host:port`, `[v6]` or `[v6]:port` into the host (brackets kept) and the port digits.
/// `None` if a bracket is not closed, if anything but a port follows the `]`, or if a port is empty, not
/// digits, or above 65535: a browser would read such an address as something else, or refuse it.
fn split_port(hostport: &str) -> Option<(&str, Option<&str>)> {
    let port_ok = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.trim_start_matches('0').len() <= 5 && p.trim_start_matches('0').parse::<u32>().unwrap_or(0) <= 65535;
    if hostport.starts_with('[') {
        let end = hostport.find(']')?;
        let (host, after) = hostport.split_at(end + 1);
        return match after {
            "" => Some((host, None)),
            _ => after.strip_prefix(':').filter(|p| port_ok(p)).map(|p| (host, Some(p))),
        };
    }
    match hostport.rsplit_once(':') {
        Some((h, p)) if port_ok(p) => Some((h, Some(p))),
        Some(_) => None,
        None => Some((hostport, None)),
    }
}

/// The text inside `[...]` as one canonical host: parsed as an IPv6 address (so `0:0::1`, `::0001` and `::1` are
/// one host, a zone id (`%25eth0`) or anything else that is not an address is none), an IPv4-mapped address
/// unwrapped to the IPv4 address it reaches, anything else as `[` shortest form `]`.
fn canonical_v6(inner: &str) -> Option<String> {
    let addr: std::net::Ipv6Addr = inner.parse().ok()?;
    Some(match addr.to_ipv4_mapped() {
        Some(v4) => v4.to_string(),
        None => format!("[{addr}]"),
    })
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

/// Where on the network a host (as `host_of` gives it) is, when that is not the public internet: an address or name a browser
/// reaches on this machine or the local network, never a public site. A page the agent may read is not a reason to let it
/// aim the person's browser, and their cookies, at their own machine, their router or a cloud metadata service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Private {
    /// This machine: loopback (`127.0.0.0/8`, `::1`), the unspecified address (`0.0.0.0`, `::`, which a browser connects to
    /// this machine by) and `localhost` and its subdomains.
    ThisMachine,
    /// A link-local address (`169.254.0.0/16`, which holds the cloud metadata services, and `fe80::/10`).
    LinkLocal,
    /// The local network: private ranges (`10/8`, `172.16/12`, `192.168/16`, carrier-grade `100.64/10`, `fc00::/7`), and names
    /// that only a local resolver answers: no dot at all, or a private-use ending (`.local`, `.internal`, `.lan`, ...).
    LocalNetwork,
    /// Not a unicast address a site is at (multicast, the reserved block `240.0.0.0/4` with the broadcast address).
    Reserved,
}

impl Private {
    /// For an error or a log line.
    pub fn describe(self) -> &'static str {
        match self {
            Private::ThisMachine => "this machine (loopback, localhost, 0.0.0.0, [::])",
            Private::LinkLocal => "a link-local address (169.254.0.0/16 holds cloud metadata services)",
            Private::LocalNetwork => "the local network (a private range, or a name only a local resolver answers)",
            Private::Reserved => "a reserved or multicast address",
        }
    }
}

/// Names that only a local resolver, never the public DNS, answers (RFC 6761, RFC 6762, RFC 8375, and the endings ICANN keeps
/// out of the root). A name that ends in one is the local network whatever comes before it.
const LOCAL_ENDINGS: [&str; 8] = ["local", "internal", "localdomain", "lan", "home.arpa", "intranet", "corp", "home"];

/// Public names that always answer with a loopback address (`localtest.me`, `foo.lvh.me`): a page on one of them is this machine.
const LOOPBACK_DOMAINS: [&str; 5] = ["localtest.me", "lvh.me", "vcap.me", "local.gd", "localhost.direct"];
/// Public wildcard-DNS services that answer with whatever address is written in the name (`10-0-0-1.nip.io`, `app.169.254.169.254.sslip.io`,
/// also in hex): the name says nothing the text check can rely on, so the whole domain is held to the local network's rule.
const ADDRESS_IN_NAME_DOMAINS: [&str; 4] = ["nip.io", "sslip.io", "xip.io", "traefik.me"];

/// The class of an IPv4 address that is not on the public internet, if it is not.
fn private_v4(a: std::net::Ipv4Addr) -> Option<Private> {
    let o = a.octets();
    Some(match o {
        [0, ..] | [127, ..] => Private::ThisMachine,
        [169, 254, ..] => Private::LinkLocal,
        [10, ..] | [192, 168, ..] => Private::LocalNetwork,
        [172, b, ..] if (16..=31).contains(&b) => Private::LocalNetwork,
        [100, b, ..] if (64..=127).contains(&b) => Private::LocalNetwork,
        [192, 0, 0, _] | [198, 18 | 19, ..] => Private::Reserved,
        [224..=255, ..] => Private::Reserved,
        _ => return None,
    })
}

/// The class of an IPv6 address, looking through the ways an IPv4 address rides inside one (a browser, or the network, hands
/// the packet to that IPv4 address): the deprecated IPv4-compatible form (`::7f00:1`), the NAT64 prefix (`64:ff9b::/96`) and
/// 6to4 (`2002::/16`). IPv4-mapped addresses never get here: `host_of` has already turned them into the IPv4 address.
fn private_v6(a: std::net::Ipv6Addr) -> Option<Private> {
    if a.is_unspecified() || a.is_loopback() { return Some(Private::ThisMachine); }
    let s = a.segments();
    let v4 = |hi: u16, lo: u16| std::net::Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8);
    if s[..6] == [0, 0, 0, 0, 0, 0] { return private_v4(v4(s[6], s[7])); }
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] { return private_v4(v4(s[6], s[7])); }
    if s[0] == 0x2002 { return private_v4(v4(s[1], s[2])); }
    Some(match s[0] {
        x if x & 0xffc0 == 0xfe80 => Private::LinkLocal,
        x if x & 0xfe00 == 0xfc00 || x & 0xffc0 == 0xfec0 => Private::LocalNetwork,
        x if x & 0xff00 == 0xff00 => Private::Reserved,
        _ => return None,
    })
}

/// Whether `host` (as `host_of` gives it: lower case, an IPv6 address in brackets, an IPv4-mapped address already plain IPv4) is
/// on this machine or the local network, and which. Judged on the text alone: the daemon does not resolve names, so a public name that
/// the DNS points at a private address is caught only for the wildcard-DNS services that exist to do that (`LOOPBACK_DOMAINS`,
/// `ADDRESS_IN_NAME_DOMAINS`); any other such name, and a rebinding one, is not. `None` for anything on the public internet.
pub fn private_network(host: &str) -> Option<Private> {
    if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return private_v6(v6.parse().ok()?);
    }
    if is_plain_ipv4(host) { return private_v4(host.parse().ok()?); }
    if host == "localhost" || host.ends_with(".localhost") { return Some(Private::ThisMachine); }
    if !host.contains('.') { return Some(Private::LocalNetwork); } // a bare name is looked up on the local network, search domains and all
    let under = |d: &&str| host.strip_suffix(*d).is_some_and(|p| p.is_empty() || p.ends_with('.'));
    if LOOPBACK_DOMAINS.iter().any(under) { return Some(Private::ThisMachine); }
    if ADDRESS_IN_NAME_DOMAINS.iter().any(under) { return Some(Private::LocalNetwork); }
    LOCAL_ENDINGS.iter().any(|e| host.strip_suffix(e).is_some_and(|p| p.ends_with('.'))).then_some(Private::LocalNetwork)
}

/// Whether `a` and `b` (hosts or normalized entries) are two names for this machine: `localhost`, any `127.x.y.z`, `0.0.0.0`,
/// `[::1]`, `[::]`. A deny entry for one of them denies all, since a browser reaches the same machine by each.
pub fn same_machine(a: &str, b: &str) -> bool {
    private_network(a) == Some(Private::ThisMachine) && private_network(b) == Some(Private::ThisMachine)
}

/// Does `host` (as `host_of` gives it) fall under `entry` (as `normalize_site_entry` gives it)? A name matches itself
/// and what is under it. An address is only ever itself: `1.1.1.1` is not under the entry `1.1`, and `127.0.0.1`
/// is not under `0.1`, since a number is not a domain.
pub fn host_matches(host: &str, entry: &str) -> bool {
    if host == entry {
        return true;
    }
    if host.starts_with('[') || is_plain_ipv4(host) {
        return false;
    }
    host.strip_suffix(entry).is_some_and(|p| p.ends_with('.'))
}

/// Entries of an allow or deny list in the form `host_matches` compares: what `normalize_site_entry` makes of them
/// (after the forgiving clean-up of spaces, a `*.` and trailing dots), so `[0:0:0:0:0:0:0:1]` is `[::1]` and
/// `bücher.example` is its `xn--` name. An entry that is not a host at all stays as typed: it can equal no host,
/// and `SitePolicy::try_new` is the way to hear about it.
pub fn normalize_sites(entries: Vec<String>) -> Vec<String> {
    entries.into_iter().map(|e| clean_entry(&e)).filter(|e| !e.is_empty()).map(|e| normalize_site_entry(&e).unwrap_or(e)).collect()
}

/// The forgiving first step for a list entry: no spaces round it, no leading `*.`, no trailing dots, lower case.
pub fn clean_entry(entry: &str) -> String {
    entry.trim().trim_start_matches("*.").trim_end_matches('.').to_ascii_lowercase()
}


/// The origin of an `http` or `https` address: scheme, host and port, lower-case, with the scheme's default port left out and
/// nothing cut short; never the path, query or fragment. `None` for anything else, or anything `host_of` will not read
/// (the caller binds a hash of the whole text instead, never a shared placeholder).
pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = if let Some(r) = url.strip_prefix("https://") { ("https", r) } else { ("http", url.strip_prefix("http://")?) };
    let host = host_of(url)?;
    let authority = rest.split(['/', '\\', '?', '#']).next()?;
    let hostport = authority.rsplit('@').next()?;
    // port 0 is not the default port, whatever zeros are left once the leading ones are trimmed
    let port = match split_port(hostport)?.1 { Some(p) => if p.trim_start_matches('0').is_empty() { "0".to_string() } else { p.trim_start_matches('0').to_string() }, None => String::new() };
    let default = if scheme == "https" { "443" } else { "80" };
    Some(if port.is_empty() || port == default { format!("{scheme}://{host}") } else { format!("{scheme}://{host}:{port}") })
}

/// RFC 3492 (Punycode) encoding of one label's code points, without the `xn--` prefix.
fn punycode(label: &str) -> Option<String> {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    const SKEW: u32 = 38;
    const DAMP: u32 = 700;
    fn digit(d: u32) -> char { if d < 26 { (b'a' + d as u8) as char } else { (b'0' + (d - 26) as u8) as char } }
    fn adapt(mut delta: u32, n: u32, first: bool) -> u32 {
        delta = if first { delta / DAMP } else { delta / 2 };
        delta += delta / n;
        let mut k = 0;
        while delta > ((BASE - TMIN) * TMAX) / 2 { delta /= BASE - TMIN; k += BASE; }
        k + (BASE - TMIN + 1) * delta / (delta + SKEW)
    }
    let cps: Vec<u32> = label.chars().map(|c| c as u32).collect();
    let mut out: String = label.chars().filter(char::is_ascii).collect();
    let basic = out.len() as u32;
    let mut h = basic;
    if basic > 0 { out.push('-'); }
    let (mut n, mut delta, mut bias) = (128u32, 0u32, 72u32);
    while (h as usize) < cps.len() {
        let m = *cps.iter().filter(|&&c| c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(h + 1)?)?;
        n = m;
        for &c in &cps {
            if c < n { delta = delta.checked_add(1)?; }
            if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias { TMIN } else if k >= bias + TMAX { TMAX } else { k - bias };
                    if q < t { break; }
                    out.push(digit(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                out.push(digit(q));
                bias = adapt(delta, h + 1, h == basic);
                delta = 0;
                h += 1;
            }
        }
        delta = delta.checked_add(1)?;
        n = n.checked_add(1)?;
    }
    Some(out)
}

/// RFC 3492 decoding, the inverse of `punycode`: used to check that what was encoded decodes to what was written.
fn punycode_decode(input: &str) -> Option<String> {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    const SKEW: u32 = 38;
    const DAMP: u32 = 700;
    fn adapt(mut delta: u32, n: u32, first: bool) -> u32 {
        delta = if first { delta / DAMP } else { delta / 2 };
        delta += delta / n;
        let mut k = 0;
        while delta > ((BASE - TMIN) * TMAX) / 2 { delta /= BASE - TMIN; k += BASE; }
        k + (BASE - TMIN + 1) * delta / (delta + SKEW)
    }
    let (basic, rest) = match input.rfind('-') { Some(i) => (&input[..i], &input[i + 1..]), None => ("", input) };
    let mut out: Vec<char> = basic.chars().collect();
    let (mut n, mut i, mut bias) = (128u32, 0u32, 72u32);
    let mut it = rest.chars().peekable();
    while it.peek().is_some() {
        let old = i;
        let (mut w, mut k) = (1u32, BASE);
        loop {
            let c = it.next()?;
            let d = match c { 'a'..='z' => c as u32 - 'a' as u32, 'A'..='Z' => c as u32 - 'A' as u32, '0'..='9' => c as u32 - '0' as u32 + 26, _ => return None };
            i = i.checked_add(d.checked_mul(w)?)?;
            let t = if k <= bias { TMIN } else if k >= bias + TMAX { TMAX } else { k - bias };
            if d < t { break; }
            w = w.checked_mul(BASE - t)?;
            k += BASE;
        }
        let len = out.len() as u32 + 1;
        bias = adapt(i - old, len, old == 0);
        n = n.checked_add(i / len)?;
        i %= len;
        out.insert(i as usize, char::from_u32(n)?);
        i += 1;
    }
    Some(out.into_iter().collect())
}

/// What a person typing a host name in a wide-character input method may have typed for the plain characters: the
/// ideographic, fullwidth and halfwidth full stops are dots, and the fullwidth forms of ASCII are ASCII. (A table, not
/// NFKC: anything else that is not ASCII is converted to `xn--` form and checked to survive the round trip.)
fn map_wide(s: &str) -> String {
    s.chars().map(|c| match c { '\u{3002}' | '\u{ff0e}' | '\u{ff61}' => '.', '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c), c => c }).collect()
}

/// One entry of an `ask` rule for sites, as it will be compared with `host_of`: a bare host name (and what is under
/// it), or `*.host`. Lower-cased; a name with letters outside ASCII is converted to its `xn--` form, which is what
/// a browser connects to and what a URL carries. Anything that could never equal a host (a scheme, a port, a path,
/// a leading or trailing dot, whitespace, an underscore, a bare number) is an error naming the entry, never a rule
/// that quietly asks about nothing.
pub fn normalize_site_entry(entry: &str) -> Result<String, String> {
    let fail = |why: &str| Err(format!("site entry {entry:?} {why}: use a bare host name such as bank.example or *.bank.example"));
    let e = entry.strip_prefix("*.").unwrap_or(entry);
    if e.is_empty() { return fail("is empty"); }
    if e.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}')) { return fail("has whitespace or an invisible character in it"); }
    if e.contains("://") || e.contains('/') || e.contains('\\') || e.contains('?') || e.contains('#') || e.contains('@') { return fail("is an address or a path, not a host name"); }
    let lowered = map_wide(e).to_lowercase();
    let host = if lowered.starts_with('[') {
        // an address in any spelling is the one canonical host a URL with it would have (and no port after the bracket)
        if !lowered.ends_with(']') { return fail("has a port or something else after the address (a rule is about the whole site)"); }
        host_of(&format!("https://{lowered}/")).ok_or_else(|| format!("site entry {entry:?} is not an address a browser would read: use a bare host name such as bank.example or *.bank.example"))?
    } else {
        if lowered.contains(':') { return fail("has a port in it (a rule is about the whole site)"); }
        let mut labels = vec![];
        for l in lowered.split('.') {
            if l.is_ascii() { labels.push(l.to_string()); continue; }
            match punycode(l) {
                // converted, and checked to come back as what was written: a name that does not survive is refused, not guessed at
                Some(p) if punycode_decode(&p).as_deref() == Some(l) => labels.push(format!("xn--{p}")),
                _ => return fail("cannot be converted to ASCII and back unchanged"),
            }
        }
        labels.join(".")
    };
    // the real test: the text must be exactly the host a URL made from it would have
    if host_of(&format!("https://{host}/")).as_deref() != Some(host.as_str()) { return fail("could never match a site's host"); }
    Ok(host)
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
    fn the_classes_of_private_and_public_hosts() {
        use Private::*;
        let class = |u: &str| host_of(&format!("http://{u}/")).and_then(|h| private_network(&h));
        for (host, want) in [
            ("localhost", ThisMachine), ("LOCALHOST.", ThisMachine), ("app.localhost", ThisMachine), ("127.0.0.1", ThisMachine), ("127.255.255.254", ThisMachine), ("0.0.0.0", ThisMachine), ("0.1.2.3", ThisMachine),
            ("[::1]", ThisMachine), ("[::]", ThisMachine), ("[::ffff:127.0.0.1]", ThisMachine), ("[::ffff:7f00:1]", ThisMachine), ("[::7f00:1]", ThisMachine),
            ("[64:ff9b::7f00:1]", ThisMachine), ("[2002:7f00:1::]", ThisMachine),
            ("169.254.169.254", LinkLocal), ("169.254.0.1", LinkLocal), ("[fe80::1]", LinkLocal), ("[febf::1]", LinkLocal), ("[::ffff:169.254.169.254]", LinkLocal),
            ("10.0.0.1", LocalNetwork), ("10.255.255.255", LocalNetwork), ("172.16.0.1", LocalNetwork), ("172.31.255.255", LocalNetwork), ("192.168.1.1", LocalNetwork), ("100.64.0.1", LocalNetwork), ("100.127.255.255", LocalNetwork),
            ("[fd00::1]", LocalNetwork), ("[fc00::1]", LocalNetwork), ("[fec0::1]", LocalNetwork), ("[64:ff9b::a00:1]", LocalNetwork), ("[2002:c0a8:101::1]", LocalNetwork), ("[::ffff:192.168.1.1]", LocalNetwork),
            ("localtest.me", ThisMachine), ("app.lvh.me", ThisMachine), ("a.b.vcap.me", ThisMachine), ("local.gd", ThisMachine), ("x.localhost.direct", ThisMachine),
            ("10-0-0-1.nip.io", LocalNetwork), ("app.169.254.169.254.sslip.io", LocalNetwork), ("7f000001.nip.io", LocalNetwork), ("nip.io", LocalNetwork), ("a.xip.io", LocalNetwork), ("x.traefik.me", LocalNetwork),
            ("printer.local", LocalNetwork), ("a.b.internal", LocalNetwork), ("nas.lan", LocalNetwork), ("x.home.arpa", LocalNetwork), ("router", LocalNetwork), ("intranet", LocalNetwork), ("wiki.corp", LocalNetwork),
            ("224.0.0.1", Reserved), ("255.255.255.255", Reserved), ("240.0.0.1", Reserved), ("192.0.0.8", Reserved), ("198.18.0.1", Reserved), ("[ff02::1]", Reserved),
        ] {
            assert_eq!(class(host), Some(want), "{host}");
        }
        for host in [
            "example.com", "a.test", "8.8.8.8", "1.1.1.1", "172.15.255.255", "172.32.0.1", "100.63.255.255", "100.128.0.1", "169.253.1.1", "169.255.0.1", "192.167.1.1", "192.169.0.1", "11.0.0.1", "126.255.255.255", "223.255.255.255",
            "[2001:db8::1]", "[2606:4700:4700::1111]", "[64:ff9b::808:808]", "[2002:808:808::1]", "[::808:808]", "[fbff::1]", "[fe00::1]",
            "localhost.example.com", "notlocaltest.me", "mylvh.me", "anip.io", "nip.io.example.com", "mylocal.com", "notlocalhost.com", "x.local.com", "local.example", "internal.example.org", "lanes.example", "homes.example", "corp.example.com",
        ] {
            assert_eq!(class(host), None, "{host} is on the public internet");
        }
    }

    #[test]
    fn every_name_for_this_machine_is_the_same_machine() {
        for (a, b) in [("localhost", "127.0.0.1"), ("127.0.0.1", "127.0.0.2"), ("127.0.0.1", "0.0.0.0"), ("[::1]", "127.0.0.1"), ("[::]", "localhost"), ("a.localhost", "[::1]")] {
            assert!(same_machine(a, b) && same_machine(b, a), "{a} {b}");
        }
        for (a, b) in [("127.0.0.1", "10.0.0.1"), ("localhost", "example.com"), ("127.0.0.1", "169.254.169.254"), ("10.0.0.1", "10.0.0.1"), ("example.com", "example.com")] {
            assert!(!same_machine(a, b), "{a} {b}");
        }
    }

    #[test]
    fn an_ip_address_has_one_text_whatever_the_spelling() {
        let h = |u: &str| host_of(u);
        for (u, want) in [
            ("http://[::1]/", "[::1]"), ("http://[0:0:0:0:0:0:0:1]/", "[::1]"), ("http://[0000:0000:0000:0000:0000:0000:0000:0001]:8080/x", "[::1]"), ("http://[::0001]/", "[::1]"),
            ("http://[2001:DB8:0:0:0:0:0:1]/", "[2001:db8::1]"), ("http://[2001:db8::0:1]/", "[2001:db8::1]"), ("http://[::]/", "[::]"), ("http://[fe80::1]/", "[fe80::1]"),
            ("http://[::ffff:127.0.0.1]/", "127.0.0.1"), ("http://[::ffff:7f00:1]/", "127.0.0.1"), ("http://[0:0:0:0:0:FFFF:7F00:1]:81/", "127.0.0.1"), ("http://[::ffff:169.254.169.254]/", "169.254.169.254"),
            ("http://[::1.0.0.1]/", "[::100:1]"), // IPv4-compatible is its own address: no stack connects it to 1.0.0.1
            ("http://[64:ff9b::7f00:1]/", "[64:ff9b::7f00:1]"),
        ] {
            assert_eq!(h(u).as_deref(), Some(want), "{u}");
        }
        for u in ["http://[::1]evil/", "http://[::1]:/", "http://[::1]:65536/", "http://[::1%25eth0]/", "http://[1::2::3]/", "http://[::ffff:127.1]/", "http://[]/", "http://[::1]]/"] {
            assert_eq!(h(u), None, "{u}");
        }
        assert_eq!(h("http://[::1]:65535/").as_deref(), Some("[::1]"));
        assert_eq!(h("http://example.com:0080/").as_deref(), Some("example.com"));
        assert_eq!(h("http://example.com:65536/"), None);
        assert_eq!(h("http://example.com../"), None, "one trailing dot is the root, two are no host");
    }

    #[test]
    fn an_address_is_only_ever_itself_never_under_a_shorter_one() {
        assert!(host_matches("127.0.0.1", "127.0.0.1") && host_matches("[::1]", "[::1]"));
        for (host, entry) in [("127.0.0.1", "0.1"), ("127.0.0.1", "1"), ("10.0.0.1", "0.0.1"), ("[::1]", "1]"), ("[2001:db8::1]", "db8::1]")] {
            assert!(!host_matches(host, entry), "{host} is not under {entry}");
        }
        assert!(host_matches("www.example.com", "example.com") && !host_matches("notexample.com", "example.com"));
    }

    #[test]
    fn list_entries_become_the_text_a_url_gives() {
        let n = |e: &str| normalize_sites(vec![e.into()]);
        assert_eq!(n("[0:0:0:0:0:0:0:1]"), ["[::1]"]);
        assert_eq!(n("  *.Example.COM. "), ["example.com"]);
        assert_eq!(n("[::FFFF:7F00:1]"), ["127.0.0.1"]);
        assert_eq!(n("bücher.example"), ["xn--bcher-kva.example"]);
        assert_eq!(n("https://bank.example"), ["https://bank.example"], "not a host: kept as typed, and it equals no host");
        assert!(n("  ").is_empty());
    }

    #[test]
    fn port_zero_is_not_the_default_port() {
        assert_ne!(origin_of("http://h.example:0/"), origin_of("http://h.example/"));
        assert_eq!(origin_of("http://h.example:0/").as_deref(), Some("http://h.example:0"));
        assert_eq!(origin_of("http://h.example:0080/").as_deref(), Some("http://h.example"));
        assert_eq!(origin_of("http://[::ffff:7f00:1]:8080/").as_deref(), Some("http://127.0.0.1:8080"));
        assert_eq!(origin_of("http://[0:0:0:0:0:0:0:1]:8080/").as_deref(), Some("http://[::1]:8080"));
        assert_eq!(origin_of("http://[::1]/").as_deref(), Some("http://[::1]"));
        assert_eq!(origin_of("http://h.example:65536/"), None);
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
    fn a_site_entry_is_a_bare_host_or_star_dot_host_and_anything_else_is_an_error() {
        for (given, want) in [("bank.example", "bank.example"), ("Bank.Example", "bank.example"), ("*.bank.example", "bank.example"), ("localhost", "localhost"), ("127.0.0.1", "127.0.0.1"), ("[::1]", "[::1]"), ("[0:0:0:0:0:0:0:1]", "[::1]"), ("[::FFFF:7F00:1]", "127.0.0.1"), ("bücher.example", "xn--bcher-kva.example"), ("*.Bücher.example", "xn--bcher-kva.example"), ("xn--bcher-kva.example", "xn--bcher-kva.example"), ("日本語.jp", "xn--wgv71a119e.jp")] {
            assert_eq!(normalize_site_entry(given).as_deref(), Ok(want), "{given}");
        }
        for bad in ["https://bank.example", "http://bank.example/", "bank.example:8443", ".bank.example", "bank.example/login", "bank.example?x=1", "bank.example#f", "user@bank.example", "bank.example.", "", "  ", " bank.example", "bank .example", "*.", "*", "*.*.bank.example", "bank..example", "-bank.example", "ba_nk.example", "2130706433", "127.1", "bank.example\n", "bank.example\u{0}", "a\u{200b}b.example"] {
            assert!(normalize_site_entry(bad).is_err(), "{bad:?} would never match a site, so it must not load");
        }
        // an entry that loads matches the host a browser connects to
        assert!(host_matches(&host_of("https://xn--bcher-kva.example/").unwrap(), &normalize_site_entry("bücher.example").unwrap()));
        assert!(host_matches(&host_of("https://shop.xn--bcher-kva.example/").unwrap(), &normalize_site_entry("*.bücher.example").unwrap()));
    }

    #[test]
    fn an_origin_is_scheme_host_and_port_and_nothing_else_and_nothing_cut() {
        assert_eq!(origin_of("https://Bank.Example/pay?x=1#f").as_deref(), Some("https://bank.example"));
        assert_eq!(origin_of("https://bank.example:443/").as_deref(), Some("https://bank.example"));
        assert_eq!(origin_of("http://bank.example:80").as_deref(), Some("http://bank.example"));
        assert_eq!(origin_of("https://u:p@bank.example:8443/x").as_deref(), Some("https://bank.example:8443"));
        let long = format!("https://{}.example/", "a".repeat(60));
        assert_eq!(origin_of(&long).as_deref(), Some(format!("https://{}.example", "a".repeat(60)).as_str()), "not truncated");
        let (a, b, c, d) = (origin_of("https://h.example"), origin_of("http://h.example"), origin_of("https://h.example:8443"), origin_of("https://h.example:9443"));
        assert!(a != b && a != c && c != d, "scheme and port are part of it");
        for opaque in ["", "about:blank", "javascript:alert(1)", "file:///etc/passwd", "https://", "https://exa mple.com/", "chrome://settings"] { assert_eq!(origin_of(opaque), None, "{opaque:?}"); }
    }

    #[test]
    fn wide_characters_are_mapped_and_a_name_must_survive_the_round_trip() {
        for (given, want) in [("ｂａｎｋ。ｅｘａｍｐｌｅ", "bank.example"), ("bank．example", "bank.example"), ("bank｡example", "bank.example"), ("bücher。example", "xn--bcher-kva.example"), ("*.ＢＡＮＫ.example", "bank.example")] {
            assert_eq!(normalize_site_entry(given).as_deref(), Ok(want), "{given}");
        }
        for name in ["bücher", "日本語", "münchen", "παράδειγμα", "пример", "a-ü-b"] {
            assert_eq!(punycode_decode(&punycode(name).unwrap()).as_deref(), Some(name), "{name}");
        }
        assert!(punycode_decode("a-!").is_none());
    }
}
