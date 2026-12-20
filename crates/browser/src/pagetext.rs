//! Choosing what to hand back of a page's text: a query keeps only the lines that mention it (with their
//! neighbours and the heading above), and the answer comes in pages so a long article does not fill the context.
//! Pure functions over the lines the extension read; nothing here touches the browser.

/// Characters returned when the caller does not say, and the most it may ask for.
pub const DEFAULT_CHARS: usize = 20_000;
pub const MAX_CHARS: usize = 200_000;
/// How many links `include_links` may add (the extension reads at most this many too).
pub const MAX_LINKS: usize = 150;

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
    match query.filter(|q| !q.is_empty()) {
        Some(q) => slice(&filter_lines(full, q), offset, chars),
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
