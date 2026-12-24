//! What `open_resource` may open, judged before anything is handed to the operating system: a web address (http, https), a
//! mail link, or an existing local file or folder. Everything else is refused, and so is anything that could be read as
//! pointing somewhere else by one parser and somewhere other by another (a backslash, a percent-encoded host, control
//! characters), because the site rules compare the host this module reads with the one a browser connects to.
use crate::sites::host_of;

/// An address or path that passed `resolve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceTarget {
    /// An http(s) address and the host the site rules judge.
    Web { url: String, host: String },
    /// A `mailto:` link.
    Mail { url: String },
    /// An existing local path (absolute, `~` and `file://` already turned into it).
    File { path: String },
}

impl ResourceTarget {
    /// What is handed to the system opener.
    pub fn argument(&self) -> &str {
        match self { ResourceTarget::Web { url, .. } | ResourceTarget::Mail { url } => url, ResourceTarget::File { path } => path }
    }

    /// A line for the audit log and the person: where it goes, never a query or a fragment (they carry tokens). A file is
    /// its name only (a path is the person's directory layout, and often their name).
    pub fn describe(&self) -> String {
        match self {
            ResourceTarget::Web { url, .. } => crate::origin_for_log(url),
            ResourceTarget::Mail { .. } => "a mail link".into(),
            ResourceTarget::File { path } => format!("the {}", crate::browser::file_name_for_log(path)),
        }
    }
}

/// `describe` for a request not yet judged (an audit line is written before anything is checked): the same words, never more than
/// where it goes.
pub fn describe_raw(raw: &str) -> String {
    let v = raw.trim();
    let lower: String = v.chars().take(8).collect::<String>().to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") { crate::origin_for_log(v) }
    else if lower.starts_with("mailto:") { "a mail link".into() }
    else if lower.starts_with("file:") { "a file".into() }
    else if scheme_of(v).is_some_and(|s| s.len() > 1) { "an address that is not opened".into() }
    else { format!("the {}", crate::browser::file_name_for_log(v)) }
}

/// What the person is shown when asked to approve it: more than the audit line has, because the person is the one deciding and a file
/// name or a bare "mail link" is not enough to decide on. The address of a mail link, the whole path of a file; never a web address's
/// query or fragment.
pub fn describe_for_person(raw: &str) -> String {
    let v = raw.trim();
    let lower: String = v.chars().take(7).collect::<String>().to_ascii_lowercase();
    if lower == "mailto:" {
        let to = v[7..].split(['?', '#']).next().unwrap_or("");
        return format!("a mail link to {}", crate::quote(to));
    }
    // a path of any kind (`/x`, `~/x`, `C:\x`, `\\server\share\x`), always quoted, even when quoting changes nothing: a
    // value with spaces is then one value to a reader that strips quoted values (an OS notification), not words that look
    // like the summary's own. A web address, a `file:` link and any other scheme keep their own words (`scheme_of` takes a
    // one-letter "scheme" for what is a drive letter, so it is a path here)
    let addressed = lower.starts_with("http://") || lower.starts_with("https:") || lower.starts_with("file:") || scheme_of(v).is_some_and(|s| s.len() > 1);
    if !addressed { return format!("the file {}", crate::quote(v)); }
    describe_raw(v)
}

/// Why a resource was not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Not something `open_resource` opens, or not well formed (becomes `invalid_input`).
    Invalid(String),
    /// A path that is not there (becomes `not_found`).
    NotFound(String),
}

fn invalid<T>(why: impl Into<String>) -> Result<T, Refusal> { Err(Refusal::Invalid(why.into())) }

/// The scheme of `value` (lowercase, without the colon), if it starts with one.
fn scheme_of(value: &str) -> Option<String> {
    let colon = value.find(':')?;
    let s = &value[..colon];
    let mut chars = s.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic() && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))).then(|| s.to_ascii_lowercase())
}

/// `%41` -> `A`; refuses a bad escape, a NUL, and bytes that are not UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            let v = u8::from_str_radix(hex, 16).ok()?;
            if v == 0 { return None; }
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Classify `raw`. `home` stands for `~`; `exists` says whether a path names a file or a folder.
pub fn resolve(raw: &str, home: &str, exists: impl Fn(&str) -> bool) -> Result<ResourceTarget, Refusal> {
    let value = raw.trim();
    if value.is_empty() { return invalid("resource is empty"); }
    if value.len() > 4000 || value.chars().any(|c| c.is_control()) { return invalid("resource has control characters or is too long"); }
    // a single letter and a colon is a Windows drive, a path and not a scheme
    if let Some(scheme) = scheme_of(value).filter(|s| s.len() > 1) {
        if !matches!(scheme.as_str(), "http" | "https" | "mailto" | "file") {
            return invalid(format!("unsupported URL scheme '{scheme}': open_resource opens http, https, mailto and file URLs"));
        }
        if value.chars().any(char::is_whitespace) { return invalid("a URL has no spaces: encode them"); }
        match scheme.as_str() {
            "mailto" => {
                if value.len() <= "mailto:".len() { return invalid("mailto: needs an address"); }
                // a mail app may attach a file a link names (`attach=`, `attachment=`): that is a file read, not a link. Only the headers
                // that are text are accepted, by their decoded names, so an escaped or odd spelling of `attach` is not one of them
                if !mailto_headers_are_text(&value["mailto:".len()..]) { return invalid("a mail link may carry to, cc, bcc, subject and body only (not an attachment)"); }
                return Ok(ResourceTarget::Mail { url: format!("mailto:{}", &value["mailto:".len()..]) });
            }
            "file" => {
                let after = &value["file:".len()..];
                let rest = after.strip_prefix("//").ok_or_else(|| Refusal::Invalid("a file URL looks like file:///path".into()))?;
                let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
                if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) { return invalid("a file URL names this computer only"); }
                let path = path.split(['?', '#']).next().unwrap_or("");
                let path = percent_decode(path).ok_or_else(|| Refusal::Invalid("the file URL is not valid".into()))?;
                return file_target(&path, exists);
            }
            _ => {
                // the host the site rules judge must be the one a browser connects to: no backslash (a browser reads it as `/`), no
                // percent-escape in the authority (a browser decodes it, a parser may not), and the authority right after `scheme://`
                if value.contains('\\') { return invalid("a backslash in a URL is read differently by browsers: use /"); }
                let after = &value[scheme.len() + 1..];
                let Some(rest) = after.strip_prefix("//") else { return invalid("an http address looks like https://host/path") };
                let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
                if authority.contains('%') { return invalid("an escape in the host is read differently by browsers"); }
                // the scheme is handed on in lower case, as the host is judged from it
                let url = format!("{scheme}:{after}");
                let Some(host) = host_of(&url) else { return invalid("the address has no host, or one that two parsers could read differently") };
                return Ok(ResourceTarget::Web { url, host });
            }
        }
    }
    if (value == "~" || value.starts_with("~/")) && home.trim_matches('/').is_empty() { return invalid("~ is not known here: give the full path"); }
    let path = if value == "~" { home.to_string() } else if let Some(rest) = value.strip_prefix("~/") { format!("{}/{}", home.trim_end_matches('/'), rest) } else { value.to_string() };
    file_target(&path, exists)
}

/// Whether every `name=value` after the `?` of a mail link names a text header (the part before the `?` is the address). The names
/// are judged as written and again after the whole query is decoded and split anew, as a client that decodes first would read it.
fn mailto_headers_are_text(rest: &str) -> bool {
    // a fragment is no part of a mail link, and a client may read it as more of the link: not accepted
    if rest.contains('#') { return false; }
    let (address, query) = match rest.split_once('?') { Some((a, q)) => (a, q), None => (rest, "") };
    // an escaped `?`, `&` or `=` in the address would be read as a header by a client that decodes before it splitting
    if percent_decode(address).is_none_or(|a| a.contains(['?', '&', '=', '#'])) { return false; }
    if query.is_empty() { return true; }
    let text_header = |name: &str| matches!(name.to_ascii_lowercase().as_str(), "to" | "cc" | "bcc" | "subject" | "body");
    let as_written = query.split('&').filter(|f| !f.is_empty()).all(|field| {
        let name = field.split('=').next().unwrap_or("");
        percent_decode(name).is_some_and(|n| !n.contains('%') && text_header(&n))
    });
    let Some(decoded) = percent_decode(query) else { return false };
    as_written && decoded.split('&').filter(|f| f.contains('=')).all(|field| text_header(field.split('=').next().unwrap_or("")))
}

fn file_target(path: &str, exists: impl Fn(&str) -> bool) -> Result<ResourceTarget, Refusal> {
    let absolute = path.starts_with('/') || (path.len() >= 3 && path.as_bytes()[1] == b':' && matches!(path.as_bytes()[2], b'\\' | b'/') && path.as_bytes()[0].is_ascii_alphabetic());
    if !absolute { return invalid("pass an absolute or ~ path, not a relative one"); }
    if path.split(['/', '\\']).any(|p| p == "..") { return invalid("a path with .. is not accepted: give the path itself"); }
    if !exists(path) { return Err(Refusal::NotFound(format!("no file or folder at {}", crate::browser::file_name_for_log(path)))); }
    Ok(ResourceTarget::File { path: path.to_string() })
}

/// File kinds that the system's default handler would *run* rather than show: opening one with the default app is starting a
/// program, which `open_resource` does not do (name an app to open it in, and the app policy decides).
const RUNS_WHEN_OPENED: &[&str] = &[
    // programs, installers, disk images and the bundles that behave like them
    "app", "command", "tool", "workflow", "action", "terminal", "pkg", "mpkg", "dmg", "iso", "sparseimage", "sparsebundle", "scpt", "scptd",
    "applescript", "osascript", "shortcut", "mobileconfig", "plugin", "saver", "prefpane", "service", "qlgenerator", "xpc", "kext",
    "sh", "bash", "zsh", "ksh", "csh", "fish", "bat", "cmd", "com", "exe", "msi", "msp", "scr", "ps1", "psm1", "vbs", "vbe", "jse", "js",
    "wsf", "wsh", "jar", "lnk", "desktop", "appimage", "run", "bin", "py", "pyw", "pl", "rb", "php", "lua", "tcl",
    // links: they open an address in the browser, which the site rules would otherwise judge
    "url", "webloc", "inetloc", "fileloc",
    // pages and documents the default app is a browser for: they run their own scripts and fetch from the web
    "html", "htm", "xhtml", "xht", "shtml", "svg", "svgz", "webarchive", "mht", "mhtml",
];

/// A file that is only a pointer to an address (a link): opening it in any app that follows links goes to a site the site rules judge.
const LINK_FILES: &[&str] = &["url", "webloc", "inetloc", "fileloc", "desktop", "lnk"];
/// A page a browser renders, scripts and all.
const PAGE_FILES: &[&str] = &["html", "htm", "xhtml", "xht", "shtml", "shtm", "svg", "svgz", "webarchive", "mht", "mhtml", "xml", "xsl", "xslt"];

/// Whether the start of a file reads as a page (markup that a browser renders and runs scripts in) whatever the file is called.
pub fn looks_like_page(head: &[u8]) -> bool {
    // UTF-16 and UTF-32 spell every character with NUL bytes between: without them it reads the same
    let plain: Vec<u8> = head[..head.len().min(4096)].iter().copied().filter(|b| *b != 0).collect();
    let text = String::from_utf8_lossy(&plain).to_ascii_lowercase();
    ["<!doctype html", "<html", "<svg", "<?xml", "<script", "<body", "<head", "<iframe", "<meta http-equiv"].iter().any(|m| text.contains(m))
}

fn extension_of(path: &str) -> Option<String> {
    path.rsplit(['/', '\\']).next().unwrap_or("").rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())
}

/// Whether `path` is a link file (any app that opens it goes where it points).
pub fn is_link_file(path: &str) -> bool { extension_of(path).is_some_and(|e| LINK_FILES.contains(&e.as_str())) }

/// Whether `path` is a page that a browser would run.
pub fn is_page_file(path: &str) -> bool { extension_of(path).is_some_and(|e| PAGE_FILES.contains(&e.as_str())) }

/// Apps that show a page as text (an editor), by the name a person writes. Any other app may render it and run its scripts, so a page is
/// opened only in these; this is an allow-list because a list of browsers is never complete.
const TEXT_APPS: &[&str] = &["textedit", "visual studio code", "code", "xcode", "sublime text", "bbedit", "nova", "textmate", "coteditor", "zed", "cursor", "atom", "notepad", "notepad++", "gedit", "kate", "vim", "macvim", "emacs"];

/// Whether `app` is one that shows a page as text and runs nothing in it.
pub fn app_shows_pages_as_text(app: &str) -> bool { TEXT_APPS.contains(&app_key(app).as_str()) }

/// Whether opening `path` with the default app would run it: by its kind, or because it is a program file (any execute bit).
pub fn runs_when_opened(path: &str, is_executable_file: bool) -> bool {
    let ext = extension_of(path);
    is_executable_file || ext.is_some_and(|e| RUNS_WHEN_OPENED.contains(&e.as_str()))
}

/// An app's name as a person writes it, for comparing: lower case, no `.app`.
fn app_key(app: &str) -> String {
    let k = app.trim().to_lowercase();
    k.strip_suffix(".app").unwrap_or(&k).trim().to_string()
}

/// Apps that exist to run what they are given (a terminal, a script runner, an installer): handing one a file is starting it.
const RUNNERS: &[&str] = &[
    "terminal", "iterm", "iterm2", "warp", "alacritty", "kitty", "wezterm", "ghostty", "hyper", "tabby", "script editor", "automator",
    "installer", "diskimagemounter", "archive utility", "python launcher", "pythonw", "shortcuts", "shortcuts events", "osascript",
];

/// Whether `app` is one that runs any file it is asked to open. A list of names is a best effort: the person's app policy is what
/// decides which apps may be used at all.
pub fn app_runs_files(app: &str) -> bool { RUNNERS.contains(&app_key(app).as_str()) }

/// Whether `app` starts a program it is asked to open (the Finder opens a `.app` or a `.command` as a double click does).
pub fn app_starts_programs(app: &str) -> bool { app_runs_files(app) || app_key(app) == "finder" }

#[cfg(test)]
mod tests {
    use super::*;
    fn there(p: &str) -> bool { p.starts_with("/ok") || p.starts_with("/Users/me") || p.starts_with("C:") }
    fn web(url: &str, host: &str) -> ResourceTarget { ResourceTarget::Web { url: url.into(), host: host.into() } }

    #[test]
    fn web_mail_and_files_are_told_apart() {
        assert_eq!(resolve(" https://Example.com/a?b=1 ", "/Users/me", there), Ok(web("https://Example.com/a?b=1", "example.com")));
        assert_eq!(resolve("mailto:a@b.test", "/Users/me", there), Ok(ResourceTarget::Mail { url: "mailto:a@b.test".into() }));
        assert_eq!(resolve("~/notes.txt", "/Users/me", there), Ok(ResourceTarget::File { path: "/Users/me/notes.txt".into() }));
        assert_eq!(resolve("~", "/Users/me", there), Ok(ResourceTarget::File { path: "/Users/me".into() }));
        assert_eq!(resolve("file:///ok/My%20Doc.pdf", "/Users/me", there), Ok(ResourceTarget::File { path: "/ok/My Doc.pdf".into() }));
        assert_eq!(resolve("file://localhost/ok/a.txt", "/Users/me", there), Ok(ResourceTarget::File { path: "/ok/a.txt".into() }));
        assert_eq!(resolve("C:\\ok\\a.txt", "/Users/me", there), Ok(ResourceTarget::File { path: "C:\\ok\\a.txt".into() }), "a drive letter is a path, not a scheme");
    }

    #[test]
    fn anything_two_parsers_could_read_apart_is_refused() {
        for bad in ["javascript:alert(1)", "data:text/html,x", "ftp://a.test/", "vbscript:x", "tel:123", "https://a.test\\@evil.test/", "https://a.test%2f@evil.test/", "https://evil%2ecom/", "https:/a.test", "https://", "https:///x", "http://2130706433/", "https://a b.test/", "https://a.test/\u{0}", "mailto:", "file://evil.test/x", "file:/ok/x", "relative/path", "~user/x", "./x", "/ok/../etc/passwd", ""] {
            assert!(matches!(resolve(bad, "/Users/me", there), Err(Refusal::Invalid(_))), "{bad:?}: {:?}", resolve(bad, "/Users/me", there));
        }
        assert!(matches!(resolve("/nothing/here", "/Users/me", there), Err(Refusal::NotFound(_))));
        assert!(matches!(resolve("file:///nothing", "/Users/me", there), Err(Refusal::NotFound(_))));
        assert!(matches!(resolve("file:///ok/%00", "/Users/me", there), Err(Refusal::Invalid(_))));
        assert!(matches!(resolve("file:///ok/%zz", "/Users/me", there), Err(Refusal::Invalid(_))));
    }

    #[test]
    fn a_scheme_is_handed_on_in_lower_case_a_mail_link_attaches_nothing_and_an_unknown_home_is_no_home() {
        assert_eq!(resolve("HTTPS://A.test/x", "/Users/me", there), Ok(web("https://A.test/x", "a.test")));
        assert_eq!(resolve("MAILTO:a@b.test", "/Users/me", there), Ok(ResourceTarget::Mail { url: "mailto:a@b.test".into() }));
        assert!(resolve("mailto:a@b.test?subject=Hi%20there&body=x%26y&cc=c@d.test", "/Users/me", there).is_ok());
        for attach in ["mailto:a@b.test?attach=/etc/passwd", "mailto:a@b.test?subject=x&Attachment=file:///etc/hosts", "mailto:a@b.test?%61ttach=/etc/hosts", "mailto:a@b.test?att%2561ch=/x", "mailto:a@b.test?x-extra=1", "mailto:a@b.test?subject=ok&%41TTACHMENT=/x", "mailto:a@b.test#&attach=/x", "mailto:a@b.test?subject=x#&attach=/x", "mailto:a@b.test%3Fattach=/x", "mailto:a@b.test%26attach%3D/x", "mailto:a@b.test?subject=hi%26attach%3D/etc/hosts", "mailto:a@b.test?body=x%26ATTACHMENT%3Dfile:///etc/passwd"] {
            assert!(matches!(resolve(attach, "/Users/me", there), Err(Refusal::Invalid(_))), "{attach}");
        }
        assert!(matches!(resolve("~/x", "", there), Err(Refusal::Invalid(_))));
        assert!(matches!(resolve("~", "/", there), Err(Refusal::Invalid(_))));
        assert_eq!(describe_raw("file:///Users/me/secret-plans/q3.pdf"), "a file");
        assert_eq!(describe_raw("https://a.test/p?token=SECRET"), "https://a.test");
        assert_eq!(describe_for_person("mailto:ann@b.test?subject=hi&body=secret"), "a mail link to \"ann@b.test\"");
        assert_eq!(describe_for_person("/Users/me/plans/q3.pdf"), "the file \"/Users/me/plans/q3.pdf\"");
        // every kind of path is quoted whole, Windows ones too (a drive letter is not a scheme here)
        assert_eq!(describe_for_person(r"C:\Users\Ann\Bank Statements"), r#"the file "C:\\Users\\Ann\\Bank Statements""#);
        assert_eq!(describe_for_person(r"\\server\share\Q3"), r#"the file "\\\\server\\share\\Q3""#);
        assert_eq!(describe_for_person("~/Notes/Plan"), r#"the file "~/Notes/Plan""#);
        assert_eq!(describe_for_person("file:///Users/me/x.pdf"), "a file");
        assert_eq!(describe_for_person("https://bank.example/a?b=c"), describe_raw("https://bank.example/a?b=c"));
        assert_eq!(describe_for_person("https://a.test/p?token=SECRET#x"), "https://a.test");
    }

    #[test]
    fn the_audit_line_names_where_it_goes_never_a_query_or_a_directory() {
        assert_eq!(web("https://a.test/p?token=SECRET#f", "a.test").describe(), "https://a.test");
        assert!(!ResourceTarget::File { path: "/Users/me/secret-plans/q3.pdf".into() }.describe().contains("secret-plans"));
        assert_eq!(ResourceTarget::Mail { url: "mailto:x@y".into() }.describe(), "a mail link");
    }

    #[test]
    fn the_apps_that_run_what_they_are_given_are_known_by_any_spelling() {
        for a in ["Terminal", "terminal.app", " iTerm2 ", "Script Editor", "Archive Utility"] { assert!(app_runs_files(a), "{a}"); }
        for a in ["TextEdit", "Safari", "Visual Studio Code", "Finder", "Preview"] { assert!(!app_runs_files(a), "{a}"); }
        assert!(app_starts_programs("Finder") && app_starts_programs("terminal") && !app_starts_programs("TextEdit"));
    }

    #[test]
    fn links_pages_and_browsers_are_told_apart() {
        for l in ["/ok/a.webloc", "/ok/a.INETLOC", "/ok/x.url", "/ok/x.fileloc"] { assert!(is_link_file(l), "{l}"); }
        for p in ["/ok/a.html", "/ok/b.SVG", "/ok/c.webarchive"] { assert!(is_page_file(p) && !is_link_file(p), "{p}"); }
        assert!(looks_like_page(b"  <!DOCTYPE HTML><p>x") && looks_like_page(b"<?xml version='1.0'?><svg/>") && looks_like_page(b"hello <script>x</script>"));
        assert!(looks_like_page(b"\xff\xfe<\0h\0t\0m\0l\0>\0") && looks_like_page(b"<\0!\0D\0O\0C\0T\0Y\0P\0E\0 \0h\0t\0m\0l\0"));
        assert!(!looks_like_page(b"just some notes\nwith a < sign") && !looks_like_page(b"%PDF-1.7"));
        assert!(is_page_file("/ok/a.XML") && is_page_file("/ok/a.xslt"));
        assert!(!is_page_file("/ok/notes.txt") && !is_link_file("/ok/notes.txt"));
        for t in ["TextEdit", "textedit.app", "Visual Studio Code", "BBEdit"] { assert!(app_shows_pages_as_text(t), "{t}"); }
        for t in ["Safari", "Google Chrome", "Firefox", "Some New Browser", "Preview", "Mail", "Finder"] { assert!(!app_shows_pages_as_text(t), "{t}"); }
    }

    #[test]
    fn what_the_default_app_would_run_is_told_from_what_it_would_show() {
        for run in ["/ok/Tool.app", "/ok/x.COMMAND", "/ok/run.sh", "C:\\ok\\setup.exe", "/ok/a.webloc", "/ok/a.INETLOC", "/ok/page.html", "/ok/i.svg", "/ok/p.mobileconfig", "/ok/x.py", "/ok/Disk.iso", "/ok/Pane.prefPane"] { assert!(runs_when_opened(run, false), "{run}"); }
        for show in ["/ok/notes.txt", "/ok/photo.png", "/ok/folder", "/ok/report.pdf"] { assert!(!runs_when_opened(show, false), "{show}"); }
        assert!(runs_when_opened("/ok/noext", true), "a program file, whatever it is called");
    }
}
