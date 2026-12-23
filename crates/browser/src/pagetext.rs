//! Choosing what to hand back of a page's text: a query keeps only the lines that mention it (with their
//! neighbours and the heading above), and the answer comes in pages so a long article does not fill the context.
//! Pure functions over the lines the extension read; nothing here touches the browser.

/// Characters returned when the caller does not say, and the most it may ask for.
pub const DEFAULT_CHARS: usize = 20_000;
pub const MAX_CHARS: usize = 200_000;
/// How many links `include_links` may add (the extension reads at most this many too).
pub const MAX_LINKS: usize = 150;
/// Maximum raw byte length accepted before cleaning page text (audit B9).
pub const MAX_RAW_TEXT_BYTES: usize = 2_000_000;

/// A character a person cannot see on a page but a model reads: format and bidi controls, zero-width characters,
/// the "tag" block (U+E0000..E007F, which can spell out hidden instructions), private use, and control characters
/// other than the line break. They are dropped from the page's words, never passed on.
fn invisible(c: char) -> bool {
    matches!(c, '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}' | '\u{e000}'..='\u{f8ff}' | '\u{e0000}'..='\u{e0fff}' | '\u{f0000}'..='\u{10ffff}')
        || (c.is_control() && c != '\n')
}

/// The page's words without the characters a person cannot see (see `invisible`).
pub fn clean(text: &str) -> String { text.chars().filter(|c| !invisible(*c)).collect() }

/// Reject raw page text over [`MAX_RAW_TEXT_BYTES`] before allocating a cleaned copy (audit B9).
pub fn clean_bounded(text: &str) -> Option<String> {
    if text.len() > MAX_RAW_TEXT_BYTES {
        return None;
    }
    Some(clean(text))
}

/// The query as the page's lines are written: no invisible characters, runs of white space made one space.
pub fn clean_query(q: &str) -> String { clean(q).split_whitespace().collect::<Vec<_>>().join(" ") }

pub struct Page {
    /// What to show.
    pub text: String,
    /// Where the page ended, if there is more: pass it as the next `offset`.
    pub next: Option<usize>,
    /// Characters in all, before paging.
    pub total: usize,
}

/// Keep the lines that contain `query` (any case), each with the line before and after it and the nearest heading
/// above it; groups that are not next to each other are separated by `...`.
pub fn filter_lines(text: &str, query: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let q = query.to_lowercase();
    let mut keep = vec![false; lines.len()];
    // one pass: the heading above a line is the last one seen, so a page of many lines is not searched again for each
    let mut heading: Option<usize> = None;
    for (i, l) in lines.iter().enumerate() {
        if l.starts_with('#') { heading = Some(i); }
        if !l.to_lowercase().contains(&q) {
            continue;
        }
        keep[i] = true;
        if i > 0 { keep[i - 1] = true; }
        if i + 1 < lines.len() { keep[i + 1] = true; }
        if let Some(h) = heading { keep[h] = true; }
    }
    let mut out = String::new();
    let mut last: Option<usize> = None;
    for (i, l) in lines.iter().enumerate() {
        if !keep[i] {
            continue;
        }
        if last.is_some_and(|p| p + 1 != i) {
            out.push_str("...\n");
        }
        out.push_str(l);
        out.push('\n');
        last = Some(i);
    }
    out
}

/// `chars` characters of `text` from `offset` (both in characters, not bytes).
pub fn slice(text: &str, offset: usize, chars: usize) -> Page {
    let total = text.chars().count();
    let start = text.char_indices().nth(offset).map_or(text.len(), |(b, _)| b);
    let rest = &text[start..];
    let end = rest.char_indices().nth(chars).map_or(rest.len(), |(b, _)| b);
    let next = (offset + chars < total).then_some(offset + chars);
    Page { text: rest[..end].to_string(), next, total }
}

/// The page's lines, narrowed by `query` if given, then one page of them.
pub fn select(full: &str, offset: usize, max_chars: Option<usize>, query: Option<&str>) -> Page {
    let chars = max_chars.unwrap_or(DEFAULT_CHARS).clamp(1, MAX_CHARS);
    // the page's lines are written with single spaces and no invisible characters, so the query must be too
    let q = query.map(clean_query).filter(|q| !q.is_empty());
    match q {
        Some(q) => slice(&filter_lines(full, &q), offset, chars),
        None => slice(full, offset, chars),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "# Title\nintro line\n## Pricing\nthe free plan\nthe pro plan costs 10\nbilling is monthly\n## Support\nemail us\nphone us";

    #[test]
    fn a_query_keeps_the_matching_lines_their_neighbours_and_the_heading_above() {
        let f = filter_lines(PAGE, "PRO PLAN");
        assert_eq!(f, "## Pricing\nthe free plan\nthe pro plan costs 10\nbilling is monthly\n");
    }

    #[test]
    fn groups_that_are_apart_are_separated() {
        let f = filter_lines(PAGE, "intro");
        assert!(f.starts_with("# Title\nintro line\n## Pricing\n"), "{f}");
        let f = filter_lines(PAGE, "phone");
        assert_eq!(f, "## Support\nemail us\nphone us\n");
        let f = filter_lines("a\nx1\nb\nc\nd\ne\nx2\nf", "x");
        assert_eq!(f, "a\nx1\nb\n...\ne\nx2\nf\n");
    }

    #[test]
    fn what_a_person_cannot_see_is_dropped_from_the_pages_words() {
        // bidi override, zero-width space, a "tag" spelling hidden letters, a bell, a private-use character
        let sneaky = "hello\u{202e}dlrow\u{200b} \u{e0049}\u{e0067}\u{e006e}ore\u{7}\u{e001}!";
        assert_eq!(clean(sneaky), "hellodlrow ore!");
        assert_eq!(clean("two\nlines\there"), "two\nlineshere", "a tab is a control character too (the page's own spacing was collapsed before)");
        assert_eq!(clean("plain ascii, ünïcode and 日本語"), "plain ascii, ünïcode and 日本語");
    }

    #[test]
    fn a_query_is_matched_the_way_the_page_was_written() {
        assert_eq!(clean_query("  pro \n  plan\u{200b} "), "pro plan");
        let p = select("a\nthe pro plan\nb", 0, None, Some("pro   plan"));
        assert!(p.text.contains("the pro plan"), "{}", p.text);
    }

    #[test]
    fn no_match_is_empty() {
        assert_eq!(filter_lines(PAGE, "zebra"), "");
    }

    #[test]
    fn pages_are_cut_in_characters_not_bytes_and_say_where_the_next_starts() {
        let p = slice("héllo wörld", 0, 5);
        assert_eq!((p.text.as_str(), p.next, p.total), ("héllo", Some(5), 11));
        let p = slice("héllo wörld", 5, 100);
        assert_eq!((p.text.as_str(), p.next), (" wörld", None));
        let p = slice("abc", 10, 5);
        assert_eq!((p.text.as_str(), p.next), ("", None));
    }

    #[test]
    fn the_size_is_clamped() {
        let big = "x".repeat(MAX_CHARS + 50);
        let p = select(&big, 0, Some(10_000_000), None);
        assert_eq!(p.text.len(), MAX_CHARS);
        assert_eq!(p.next, Some(MAX_CHARS));
        assert_eq!(select("abc", 0, Some(0), None).text, "a", "at least one character");
    }

    #[test]
    fn a_query_is_paged_after_it_is_applied() {
        let p = select(PAGE, 0, Some(12), Some("pro"));
        assert_eq!(p.text, "## Pricing\nt");
        assert!(p.next.is_some());
    }
}
