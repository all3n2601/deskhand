//! Web addresses as a policy sees them: the host of an `http`/`https` URL, parsed the way a browser would
//! (or not at all), and the suffix rule sites are matched by. The browser crate's site policy and the
//! engine's `ask` rules for sites both use this, so one parser decides what "the same site" means.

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

pub fn host_matches(host: &str, entry: &str) -> bool {
    host == entry || host.strip_suffix(entry).is_some_and(|p| p.ends_with('.'))
}

pub fn normalize_sites(entries: Vec<String>) -> Vec<String> {
    entries.into_iter().map(|e| e.trim().trim_start_matches("*.").trim_end_matches('.').to_ascii_lowercase()).filter(|e| !e.is_empty()).collect()
}


/// The origin of an `http` or `https` address: scheme, host and port, lower-case, with the scheme's default port left out and
/// nothing cut short; never the path, query or fragment. `None` for anything else, or anything `host_of` will not read
/// (the caller binds a hash of the whole text instead, never a shared placeholder).
pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = if let Some(r) = url.strip_prefix("https://") { ("https", r) } else { ("http", url.strip_prefix("http://")?) };
    let host = host_of(url)?;
    let authority = rest.split(['/', '\\', '?', '#']).next()?;
    let hostport = authority.rsplit('@').next()?;
    let port = match hostport.rsplit_once(':') {
        Some((_, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => p.trim_start_matches('0').to_string(),
        _ => String::new(),
    };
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
        delta += 1;
        n += 1;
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
        lowered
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
        for (given, want) in [("bank.example", "bank.example"), ("Bank.Example", "bank.example"), ("*.bank.example", "bank.example"), ("localhost", "localhost"), ("127.0.0.1", "127.0.0.1"), ("[::1]", "[::1]"), ("bücher.example", "xn--bcher-kva.example"), ("*.Bücher.example", "xn--bcher-kva.example"), ("xn--bcher-kva.example", "xn--bcher-kva.example"), ("日本語.jp", "xn--wgv71a119e.jp")] {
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
