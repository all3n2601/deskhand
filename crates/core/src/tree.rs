use serde::{Deserialize, Serialize};

/// One element in an app's accessibility tree. `id` is a child-index path from
/// the app root ("" is the root, "0.2.1" is root's child 0 -> child 2 -> child 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
    /// Descendants left out below this node, at least this many (0 = none were): a closed menu, a
    /// subtree past the depth limit, or siblings cut by the node budget.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub collapsed: usize,
    /// Where the element is on screen, in points, when the backend knows. Not shown in the text unless asked
    /// for (it would cost a model a lot and rarely matters); it is what a click by position or a picture
    /// needs, and lets any reader tell what is inside a window or a scrolled area.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Bounds>,
    /// Something the reader must know about how this node was shown (set by `dialog_scoped`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The platform says this element is a modal dialog: the rest of its app cannot be used until it is dismissed
    /// (AT-SPI `MODAL` on a dialog, alert or file chooser; UI Automation `WindowPattern.IsModal`). Its role stays what the
    /// platform calls it (a dialog is a window there, and still counts as one); `dialog_scoped` treats it like a sheet.
    #[serde(default, skip_serializing_if = "is_false")]
    pub modal: bool,
    /// The platform says this row is selected (macOS `AXSelected`, read for rows only). Not shown in the text; what an
    /// `expect` with `selected` checks, so a recipe can make sure the item it is about to act on is the one selected.
    #[serde(default, skip_serializing_if = "is_false")]
    pub selected: bool,
    /// For finding the node again, never shown: the part of its name that does not change while the page works. A
    /// container a page names by everything inside it (`<div role="dialog">` with no label) has a `title` that changes
    /// with every word that does, so it cannot say whether the container is the same one; the page then sends the name it
    /// was given on purpose (`aria-label`, `aria-labelledby`, `title`), possibly none. `None`: the title is the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
}

fn is_zero(n: &usize) -> bool { *n == 0 }
fn is_false(b: &bool) -> bool { !*b }

/// A rectangle in screen points: top-left corner and size, rounded to whole points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Bounds {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self { Self { x, y, w, h } }
    /// The middle, which is where a click on this element belongs.
    pub fn center(&self) -> (i32, i32) { (self.x + self.w / 2, self.y + self.h / 2) }
    pub fn contains(&self, px: i32, py: i32) -> bool { px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h }
    /// Whether any part of the two rectangles is shared.
    pub fn overlaps(&self, o: &Bounds) -> bool { self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h }
}

/// Roles an agent can act on. Everything else is structure, shown only when it carries a label or a value.
pub const INTERACTIVE_ROLES: &[&str] = &[
    "AXButton", "AXTextField", "AXTextArea", "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXSlider",
    "AXLink", "AXMenuItem", "AXMenuBarItem", "AXMenuButton", "AXComboBox", "AXFileInput",
];

/// Roles that stand between the user and the rest of the app until dismissed.
pub const DIALOG_ROLES: &[&str] = &["AXSheet", "AXPopover"];

/// Characters that are not printable but are harmless to show as they are: the space separators
/// (a narrow no-break space is common in macOS file names) and combining accents (macOS file names
/// are often stored decomposed).
fn benign(c: char) -> bool {
    matches!(c, '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{300}'..='\u{36f}')
}

/// Characters that print as nothing (or as a blank) and are not covered by `escape_debug`: the
/// combining grapheme joiner, the Hangul fillers, the Braille blank, the interlinear annotation marks
/// and the object replacement character. They carry no text, so there is
/// no reason for a model to read them where a person sees an empty space.
fn invisible(c: char) -> bool {
    matches!(c, '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffc}')
}

/// `s` in double quotes, escaping `"`, `\`, control characters and anything that is not printable:
/// bidi overrides, zero-width characters, line and paragraph separators, the BOM, private-use and
/// unassigned code points. Titles come from the app (it may be hostile), and those characters can
/// reorder, hide or fake text in what the model reads. Ordinary text, including accents, CJK, emoji
/// and the space separators in `benign`, is left as it is, so an agent can copy a title back exactly.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() || invisible(c) || (!benign(c) && !c.escape_debug().eq(std::iter::once(c))) => {
                out.push_str(&format!("\\u{{{:x}}}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The longest title shown whole. A title is a label, not a document: one that runs on is cut so that a
/// single element (or a hostile app) cannot fill a model's context.
pub const MAX_TITLE_CHARS: usize = 300;

/// `title` quoted like `quote`, cut to `MAX_TITLE_CHARS` characters, with the count of what was cut.
pub fn quote_title(title: &str) -> String {
    let n = title.chars().count();
    if n <= MAX_TITLE_CHARS { return quote(title); }
    let head: String = title.chars().take(MAX_TITLE_CHARS).collect();
    format!("{}…\" (title cut: {} more characters)", &quote(&head)[..quote(&head).len() - 1], n - MAX_TITLE_CHARS)
}

/// A role or id as a bare word, when it is one (`AXButton`, `0.2.1`, `e12`, or nothing, the root's id);
/// anything else, such as a string with spaces, brackets or line breaks, is quoted, so a role chosen by
/// an app cannot add structure (`[id]`, a title, a new line) to the line it is on.
pub fn token(s: &str) -> String {
    let plain = s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-' | '/'));
    if plain { s.to_string() } else { quote(&cut_chars(s, 64)) }
}

/// A name (an app's, a process's) as it is, when it can be shown as it is: no quote, backslash, control
/// or invisible character. Otherwise quoted, so a name with a line break in it stays on one line.
pub fn shown(s: &str) -> String {
    let q = quote(&cut_chars(s, 200));
    if q.len() == s.len() + 2 && q[1..q.len() - 1] == *s { s.to_string() } else { q }
}

/// `s` on one line: control characters and line breaks written as escapes, nothing else touched (for
/// text that is mostly ours, such as a summary, with a name from the app inside).
pub fn one_line(s: &str) -> String {
    let q = quote(s);
    // quote escapes `"` and `\` too; those are text here, not syntax
    let mut out = String::with_capacity(s.len());
    let mut chars = q[1..q.len() - 1].chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' { out.push(c); continue; }
        match chars.peek() {
            Some('"') => { chars.next(); out.push('"'); }
            Some('\\') => { chars.next(); out.push('\\'); }
            _ => out.push(c),
        }
    }
    out
}

fn cut_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}…", s.chars().take(max).collect::<String>()) }
}

/// Id of the `index`th child of `parent`.
pub fn child_id(parent: &str, index: usize) -> String {
    if parent.is_empty() { index.to_string() } else { format!("{parent}.{index}") }
}

/// Parse "0.2.1" into [0,2,1]. Empty string = the root.
pub fn parse_path(id: &str) -> Option<Vec<usize>> {
    if id.is_empty() {
        return Some(vec![]);
    }
    id.split('.').map(|p| p.parse().ok()).collect()
}

/// Keep at most `max` chars, from the end (the tail is what an append changes).
pub fn snippet(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max { s.to_string() } else { format!("…{}", s.chars().skip(n - max).collect::<String>()) }
}

/// `AXButton` as `Button`: the `AX` every macOS role starts with says nothing a model can use. Anything that does
/// not look like `AX` and a capital (a role from elsewhere) is left as it is.
pub fn short_role(role: &str) -> &str {
    match role.strip_prefix("AX") {
        Some(rest) if rest.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && !rest.starts_with("AX") => rest,
        _ => role,
    }
}

/// The role a short one stands for: `Button` is `AXButton`, `AXButton` is itself. Used on what a model sends back.
pub fn long_role(role: &str) -> String {
    if role.starts_with("AX") || !role.chars().next().is_some_and(|c| c.is_ascii_uppercase()) { role.to_string() } else { format!("AX{role}") }
}

/// How a view of the tree is written. The canonical form is what traces, deltas and old clients know:
/// `[0.4.1] AXButton "Save"` with two spaces of indent. The compact form is what a model reads (R2.9):
/// `e12 Button "Save"`, one space of indent, a closed menu folded into its menu bar item, and a row's
/// cells joined by a bare comma. It says the same, in about a fifth fewer bytes.
pub struct Fmt<'a> {
    names: Option<&'a mut dyn FnMut(&str) -> String>,
}

impl<'a> Fmt<'a> {
    pub fn canonical() -> Fmt<'static> { Fmt { names: None } }
    /// `name` turns an element's position into the short name printed for it (it is called once per printed
    /// element, in reading order, so a table that numbers on first sight numbers in reading order).
    pub fn compact(name: &'a mut dyn FnMut(&str) -> String) -> Self { Fmt { names: Some(name) } }
    pub fn is_compact(&self) -> bool { self.names.is_some() }
    pub(crate) fn id(&mut self, path: &str) -> String {
        match &mut self.names { Some(f) => f(path), None => format!("[{}]", token(path)) }
    }
    fn role(&self, role: &str) -> String { if self.is_compact() { token(short_role(role)) } else { token(role) } }
    fn indent(&self, depth: usize) -> String { if self.is_compact() { " ".repeat(depth) } else { "  ".repeat(depth) } }
}

impl Node {
    pub fn new(id: impl Into<String>, role: impl Into<String>) -> Self {
        Self { id: id.into(), role: role.into(), title: String::new(), value: None, children: vec![], collapsed: 0, bounds: None, note: None, modal: false, anchor: None, selected: false }
    }

    pub fn with_title(mut self, t: impl Into<String>) -> Self { self.title = t.into(); self }
    pub fn with_value(mut self, v: impl Into<String>) -> Self { self.value = Some(v.into()); self }
    pub fn with_selected(mut self, s: bool) -> Self { self.selected = s; self }
    pub fn with_children(mut self, c: Vec<Node>) -> Self { self.children = c; self }
    pub fn with_anchor(mut self, a: impl Into<String>) -> Self { self.anchor = Some(a.into()); self }
    /// Mark this element as a modal dialog (see `modal`).
    pub fn with_modal(mut self) -> Self { self.modal = true; self }

    /// Set every id from its position (root "", then "0", "0.1", ...). Scenario builders use
    /// this after inserting or reordering nodes, so ids always match positions.
    pub fn assign_ids(&mut self) {
        fn go(n: &mut Node, id: String) {
            for (i, c) in n.children.iter_mut().enumerate() {
                go(c, child_id(&id, i));
            }
            n.id = id;
        }
        go(self, String::new());
    }

    /// Nodes whose title or value contains `text` (any case) and, when given, whose role matches `role`
    /// (any case, with or without an `AX` prefix), ranked exact match first, then prefix, then substring
    /// (tree order within each tier). Each hit carries the label of its nearest labelled ancestor so it
    /// can be placed ("in Window \"Doc\""). Stops after `limit` hits; `.1` says how many more there were.
    pub fn search<'a>(&'a self, text: Option<&str>, role: Option<&str>, limit: usize) -> (Vec<(&'a Node, String)>, usize) {
        // padding is not part of a label: trimmed here as `suggest` trims, so the two agree on what is an exact match
        let needle = text.map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty());
        let role_needle = role.map(str::to_lowercase).filter(|r| !r.is_empty());
        let mut matches = vec![];
        // only the first `limit` matches of a tier can make the cut, so only they keep their context
        let mut per_tier = [0usize; 3];
        struct Q<'q> { needle: Option<&'q str>, role: Option<&'q str>, limit: usize }
        fn go<'a>(n: &'a Node, q: &Q, ctx: &str, per_tier: &mut [usize; 3], matches: &mut Vec<(u8, &'a Node, String)>) {
            let tier = match q.needle {
                None => Some(0),
                Some(t) => match_tier(&n.title, searchable_value(n), t),
            };
            let by_role = q.role.is_none_or(|r| role_matches(&n.role, r));
            // with neither filter nothing is selected (a find with no question)
            if (q.needle.is_some() || q.role.is_some()) && by_role {
                if let Some(rank) = tier {
                    let seen = &mut per_tier[usize::from(rank)];
                    matches.push((rank, n, if *seen < q.limit { ctx.to_string() } else { String::new() }));
                    *seen += 1;
                }
            }
            let own = if n.title.is_empty() { ctx.to_string() } else { format!("in {} {}", token(&n.role), quote_title(&n.title)) };
            for c in &n.children { go(c, q, &own, per_tier, matches); }
        }
        let q = Q { needle: needle.as_deref(), role: role_needle.as_deref(), limit };
        go(self, &q, "", &mut per_tier, &mut matches);
        // stable sort preserves tree order within each tier
        matches.sort_by_key(|(rank, _, _)| *rank);
        let total = matches.len();
        let hits: Vec<(&'a Node, String)> = matches.into_iter().take(limit).map(|(_, n, ctx)| (n, ctx)).collect();
        let extra = total.saturating_sub(hits.len());
        (hits, extra)
    }

    /// Near-match labels for a query that found nothing: distinct titles or short values of nodes
    /// matching `role` (when given) within a small edit distance of `text` (any case, trimmed like
    /// `search`), closest first. An exact label is never offered: `search` would have found it.
    pub fn suggest(&self, text: &str, role: Option<&str>, limit: usize) -> Vec<String> {
        let q = text.trim().to_lowercase();
        let qchars = q.chars().count();
        let max_dist = match qchars {
            0..=2 => return vec![],
            3..=4 => 1,
            5..=8 => 2,
            _ => 3,
        };
        // A label is considered only up to 80 characters, and an edit distance is never less than the
        // difference in length, so a longer query cannot be near anything: stop before any per-node work.
        if qchars > 80 + max_dist { return vec![]; }
        let qwords = q.split_whitespace().count().max(1);
        let role_needle = role.map(str::to_lowercase).filter(|r| !r.is_empty());
        let mut best: std::collections::HashMap<String, (usize, String)> = std::collections::HashMap::new();
        fn consider(label: &str, q: &str, qwords: usize, max_dist: usize, best: &mut std::collections::HashMap<String, (usize, String)>) {
            let trimmed = label.trim();
            let len = trimmed.chars().count();
            // every candidate (the label or a run of its words) is at most `len` long: too short to be near `q`
            if trimmed.is_empty() || len > 80 || len + max_dist < q.chars().count() { return; }
            let lower = trimmed.to_lowercase();
            let mut d = edit_distance(q, &lower, max_dist);
            if d > max_dist {
                let words: Vec<&str> = lower.split_whitespace().collect();
                if words.len() > qwords && words.len() <= 20 {
                    for w in words.windows(qwords) {
                        let cand = w.join(" ");
                        let wd = edit_distance(q, &cand, max_dist);
                        if wd < d { d = wd; }
                    }
                }
            }
            if d == 0 || d > max_dist { return; }
            match best.get(&lower) {
                Some((prev, _)) if *prev <= d => {}
                _ => { best.insert(lower, (d, trimmed.to_string())); }
            }
        }
        fn go(n: &Node, q: &str, qwords: usize, max_dist: usize, role: Option<&str>, best: &mut std::collections::HashMap<String, (usize, String)>) {
            if role.is_none_or(|r| role_matches(&n.role, r)) {
                consider(&n.title, q, qwords, max_dist, best);
                if let Some(v) = searchable_value(n) { consider(v, q, qwords, max_dist, best); }
            }
            for c in &n.children { go(c, q, qwords, max_dist, role, best); }
        }
        go(self, &q, qwords, max_dist, role_needle.as_deref(), &mut best);
        let mut out: Vec<(usize, String)> = best.into_values().collect();
        out.sort_by(|(da, la), (db, lb)| da.cmp(db).then_with(|| la.chars().count().cmp(&lb.chars().count())).then_with(|| la.cmp(lb)));
        out.into_iter().take(limit).map(|(_, l)| l).collect()
    }

    /// The smallest element that holds this screen point and has bounds, with the chain of ancestors
    /// that also hold it (outermost first). Elements without bounds are passed through, so a backend that
    /// only knows some bounds still answers with what it knows. `None` if nothing holds the point.
    pub fn at_point(&self, x: i32, y: i32) -> Option<&Node> {
        fn go(n: &Node, x: i32, y: i32) -> Option<&Node> {
            let inside = n.bounds.is_none_or(|b| b.contains(x, y));
            if !inside { return None; }
            let deeper = n.children.iter().filter_map(|c| go(c, x, y))
                .min_by_key(|c| c.bounds.map_or(i64::MAX, |b| i64::from(b.w) * i64::from(b.h)));
            deeper.or(n.bounds.is_some().then_some(n))
        }
        go(self, x, y)
    }

    /// Every node with exactly this role and title, in tree order.
    pub fn all_matching<'a>(&'a self, role: &str, title: &str) -> Vec<&'a Node> {
        let mut out = vec![];
        fn go<'a>(n: &'a Node, role: &str, title: &str, out: &mut Vec<&'a Node>) {
            if n.role == role && n.title == title { out.push(n); }
            for c in &n.children { go(c, role, title, out); }
        }
        go(self, role, title, &mut out);
        out
    }

    /// First node with this role and (when given) this exact title, pre-order.
    pub fn find(&self, role: &str, title: Option<&str>) -> Option<&Node> {
        if self.role == role && title.is_none_or(|t| self.title == t) {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(role, title))
    }

    pub fn count(&self) -> usize {
        1 + self.children.iter().map(Node::count).sum::<usize>()
    }

    /// What this subtree stands for: its nodes and what was already left out below them (`collapsed`), at least.
    fn count_with_hidden(&self) -> usize {
        1 + self.collapsed + self.children.iter().map(Node::count_with_hidden).sum::<usize>()
    }

    /// First node with this role, pre-order.
    pub fn find_first_role(&self, role: &str) -> Option<&Node> {
        if self.role == role {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find_first_role(role))
    }

    /// The node with this id. Ids are paths of the original child indexes, and a view can leave
    /// siblings out (hidden rows, a dialog's surroundings), so a child is found by its id, not by its
    /// position among the children that were kept.
    pub fn find_by_id(&self, id: &str) -> Option<&Node> {
        let path = parse_path(id)?;
        let mut n = self;
        let mut at = String::new();
        for i in path {
            at = child_id(&at, i);
            n = n.children.iter().find(|c| c.id == at)?;
        }
        Some(n)
    }

    pub fn find_by_id_mut(&mut self, id: &str) -> Option<&mut Node> {
        let path = parse_path(id)?;
        let mut n = self;
        let mut at = String::new();
        for i in path {
            at = child_id(&at, i);
            n = n.children.iter_mut().find(|c| c.id == at)?;
        }
        Some(n)
    }

    /// The same tree with every menu closed: an `AXMenu` keeps its place and its id but loses its
    /// descendants, and says how many (`collapsed`). Every other node, and every id, is unchanged, so
    /// an id read from a compact tree still means the same element to `act`. Menus are most of a
    /// typical app's tree and an agent that wants one reads the full tree instead.
    pub fn compact(&self) -> Node {
        let mut n = self.clone();
        n.close_menus();
        n
    }

    /// While a dialog is open, the part of the app that matters is that dialog: the window under it cannot
    /// be used until it is dismissed, and listing its hundreds of controls costs the reader tokens and
    /// invites acting on something that will not respond. A dialog is a sheet or popover by role (macOS),
    /// or an element the platform marked `modal` (a modal dialog, alert or file chooser on Linux, a modal
    /// window on Windows). This returns the tree cut down to the path from the root to the dialog, plus the
    /// dialog in full. Siblings left out are counted in `collapsed` on the node that held them, with what they had
    /// already folded away (a window whose long list was cut is counted with the rows it did not show), ids are
    /// unchanged (an id means the same element as in the full tree), and the dialog carries a note saying
    /// what happened. Which dialog, when several are open: toolkits list a program's windows oldest first
    /// and a dialog opened from a dialog is a later one, so of the `modal` ones the last is the one in
    /// front; else the first sheet or popover. `None` when no dialog is open.
    pub fn dialog_scoped(&self) -> Option<Node> {
        fn path(n: &Node, here: &mut Vec<usize>, is: &dyn Fn(&Node) -> bool, last: bool) -> Option<Vec<usize>> {
            // the deepest-last match wins when `last`: a dialog's own children are searched after it, so one in it is found
            let mut found = if is(n) { Some(here.clone()) } else { None };
            if found.is_some() && !last { return found; }
            for (i, c) in n.children.iter().enumerate() {
                here.push(i);
                let inner = path(c, here, is, last);
                here.pop();
                if inner.is_some() {
                    found = inner;
                    if !last { break; }
                }
            }
            found
        }
        fn cut(n: &Node, path: &[usize]) -> Node {
            let Some((&i, rest)) = path.split_first() else {
                let mut d = n.clone();
                d.note = Some(crate::DIALOG_SCOPED_NOTE.into());
                return d;
            };
            let mut out = n.clone();
            out.collapsed += n.children.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, c)| c.count_with_hidden()).sum::<usize>();
            out.children = vec![cut(&n.children[i], rest)];
            out
        }
        let p = path(self, &mut vec![], &|n| n.modal, true)
            .or_else(|| path(self, &mut vec![], &|n| DIALOG_ROLES.contains(&n.role.as_str()), false))?;
        Some(cut(self, &p))
    }

    fn close_menus(&mut self) {
        if self.role == "AXMenu" && !self.children.is_empty() {
            self.collapsed = self.children.iter().map(Node::count).sum();
            self.children.clear();
            return;
        }
        for c in &mut self.children { c.close_menus(); }
    }

    /// Compact indented text form, one line per node.
    pub fn render(&self) -> String {
        let mut out = String::new();
        self.render_into(0, &mut out);
        out
    }

    /// One node as a line, without indentation or newline: `[id] role "title" = "value" (+N hidden)`.
    pub(crate) fn line(&self) -> String { self.line_with(false) }

    /// `line`, and with `bounds` the element's place on screen: ` @x,y wxh`.
    fn line_with(&self, bounds: bool) -> String { self.line_in(bounds, 0, &mut Fmt::canonical()) }

    /// `line_with` written as `fmt` says; `extra_hidden` is added to the count of what is left out below.
    pub fn line_in(&self, bounds: bool, extra_hidden: usize, fmt: &mut Fmt) -> String {
        let mut s = fmt.id(&self.id);
        s.push(' ');
        s.push_str(&fmt.role(&self.role));
        if !self.title.is_empty() {
            s.push(' ');
            s.push_str(&quote_title(&self.title));
        }
        if let Some(v) = &self.value {
            s.push_str(" = ");
            // a secret field's value is never printed, wherever it came from; that it is empty may be said
            if hides_value(self) && !v.is_empty() { s.push_str("(secret)"); } else { s.push_str(&quote(&snippet(v, 80))); }
        }
        if self.collapsed + extra_hidden > 0 {
            s.push_str(&format!(" (+{} hidden)", self.collapsed + extra_hidden));
        }
        if let (true, Some(b)) = (bounds, &self.bounds) { s.push_str(&format!(" @{},{} {}x{}", b.x, b.y, b.w, b.h)); }
        if let Some(n) = &self.note { s.push_str(&format!(" -- {}", one_line(n))); }
        s
    }

    fn render_into(&self, depth: usize, out: &mut String) {
        out.push_str(&"  ".repeat(depth));
        out.push_str(&self.line());
        out.push('\n');
        for c in &self.children {
            c.render_into(depth + 1, out);
        }
    }

    /// Worth a line of its own: something to act on, text to read, a note that content is hidden here, or a note
    /// the reader must have (a region read from pixels says so on its own line).
    pub fn informative(&self) -> bool {
        !self.title.is_empty() || self.value.is_some() || self.collapsed > 0 || self.note.is_some() || INTERACTIVE_ROLES.contains(&self.role.as_str())
    }

    /// What a model should read: `render` without the lines that say nothing (unlabelled groups, scroll
    /// areas, cells). Ids are explicit paths, so leaving a line out changes no id; its children are
    /// shown one level up. The root is always shown.
    pub fn render_view(&self) -> String { self.render_view_with(false) }

    /// `render_view`, with each element's bounds on its line when `bounds` is set.
    pub fn render_view_with(&self, bounds: bool) -> String { self.render_view_in(bounds, &mut Fmt::canonical()) }

    /// `render_view_with`, written as `fmt` says.
    pub fn render_view_in(&self, bounds: bool, fmt: &mut Fmt) -> String {
        let mut out = String::new();
        self.view_into(0, true, bounds, fmt, &mut out);
        out
    }

    /// Roles that make a row too structured to fold onto one line (a row holding a list or a table).
    const NOT_IN_A_ROW: &'static [&'static str] = &["AXRow", "AXOutline", "AXTable", "AXList", "AXScrollArea", "AXBrowser"];

    /// A list or table row whose contents are a few plain cells can be read on one line, like a person
    /// reads it. Not when something below it was cut (`collapsed`), when it holds more structure, or
    /// when it is too large to be one line.
    pub fn foldable(&self) -> bool {
        fn plain(n: &Node, informative: &mut usize) -> bool {
            n.children.iter().all(|c| {
                if c.collapsed > 0 || Node::NOT_IN_A_ROW.contains(&c.role.as_str()) { return false; }
                if c.informative() { *informative += 1; }
                plain(c, informative)
            })
        }
        let mut informative = 0;
        self.role == "AXRow" && self.collapsed == 0 && !self.children.is_empty() && plain(self, &mut informative) && informative <= 24
    }

    /// The row's contents as short segments, in tree order: a cell's text on its own (`"Today at 1:10"`),
    /// anything else as `Role "title" = "value"`, with the id in front for what can be acted on.
    /// `id_of` names an element given the nodes between the row and it (it may have side effects, such as
    /// numbering, and is called in tree order, once for each element that has a segment).
    pub fn row_segments(&self, id_of: &mut dyn FnMut(&Node, &[&Node]) -> Option<String>) -> Vec<String> { self.row_segments_in(false, id_of) }

    /// `row_segments`, with roles as `fmt` writes them when `short` (the compact form).
    fn row_segments_in(&self, short: bool, id_of: &mut dyn FnMut(&Node, &[&Node]) -> Option<String>) -> Vec<String> {
        fn go<'a>(n: &'a Node, short: bool, chain: &mut Vec<&'a Node>, id_of: &mut dyn FnMut(&Node, &[&Node]) -> Option<String>, out: &mut Vec<String>) {
            for c in &n.children {
                if c.informative() {
                    out.push(if c.role == "AXStaticText" && c.title.is_empty() && c.value.is_some() {
                        quote(&snippet(c.value.as_deref().unwrap_or_default(), 120))
                    } else {
                        let mut s = id_of(c, chain).map(|i| format!("{i} ")).unwrap_or_default();
                        s.push_str(&token(if short { short_role(&c.role) } else { &c.role }));
                        if !c.title.is_empty() { s.push(' '); s.push_str(&quote_title(&c.title)); }
                        if let Some(v) = &c.value { s.push_str(" = "); s.push_str(&quote(&snippet(v, 80))); }
                        s
                    });
                }
                chain.push(c);
                go(c, short, chain, id_of, out);
                chain.pop();
            }
        }
        let mut out = vec![];
        go(self, short, &mut vec![], id_of, &mut out);
        out
    }

    /// A closed menu with nothing to say but how much it holds: the compact form folds it into its parent.
    fn closed_menu(&self) -> bool {
        self.role == "AXMenu" && self.children.is_empty() && self.collapsed > 0 && self.title.is_empty() && self.value.is_none() && self.note.is_none()
    }

    fn view_into(&self, depth: usize, root: bool, bounds: bool, fmt: &mut Fmt, out: &mut String) {
        if self.foldable() {
            let short = fmt.is_compact();
            // find out whether the row prints before naming anything, so the row is named before its cells
            let probe = self.row_segments_in(short, &mut |n, _| INTERACTIVE_ROLES.contains(&n.role.as_str()).then(String::new));
            if root || self.informative() || !probe.is_empty() {
                out.push_str(&fmt.indent(depth));
                let head = self.line_in(bounds, 0, fmt);
                out.push_str(&head);
                let segs = self.row_segments_in(short, &mut |n, _| INTERACTIVE_ROLES.contains(&n.role.as_str()).then(|| fmt.id(&n.id)));
                if !segs.is_empty() { out.push_str(": "); out.push_str(&segs.join(if short { "," } else { ", " })); }
                out.push('\n');
            }
            return;
        }
        let show = root || self.informative();
        let fold = show && fmt.is_compact() && self.children.len() == 1 && self.children[0].closed_menu();
        if show {
            out.push_str(&fmt.indent(depth));
            out.push_str(&self.line_in(bounds, if fold { self.children[0].collapsed } else { 0 }, fmt));
            out.push('\n');
        }
        if fold { return; }
        for c in &self.children {
            c.view_into(if show { depth + 1 } else { depth }, false, bounds, fmt, out);
        }
    }

    /// A copy cut to `max` levels below this node; the cut nodes say how many children they lost.
    pub fn limited(&self, max: usize) -> Node {
        let mut n = self.clone();
        n.cut_below(max);
        n
    }

    fn cut_below(&mut self, levels: usize) {
        if levels == 0 {
            if !self.children.is_empty() {
                self.collapsed += self.children.iter().map(Node::count).sum::<usize>();
                self.children.clear();
            }
            return;
        }
        for c in &mut self.children { c.cut_below(levels - 1); }
    }
}

/// Match a role case-insensitively, accepting both `AXButton` and `Button` on either side.
fn role_matches(node_role: &str, lower_query: &str) -> bool {
    let nr = node_role.to_lowercase();
    let bare = |s: &str| -> String { s.strip_prefix("ax").unwrap_or(s).to_string() };
    bare(&nr) == bare(lower_query)
}

/// A field that takes typed text and is, or is labelled as, a password or passcode: its value is a secret.
/// (A checkbox "Remember password" is not: only what holds typed text is judged by its label.)
fn hides_value(n: &Node) -> bool {
    let r = n.role.to_ascii_lowercase();
    if r.contains("secure") || r.contains("password") { return true; }
    let takes_text = r.contains("textfield") || r.contains("textarea") || r.contains("searchfield") || r.contains("combobox");
    takes_text && { let t = n.title.to_ascii_lowercase(); t.contains("password") || t.contains("passcode") }
}

/// A label that names a secret: a password, a one-time or verification code, a PIN, a card number. The same words the
/// browser's form reader uses (`crates/browser/src/forms.rs`), for a platform whose toolkit can hand over a hidden field's
/// text with no role to say what it is (GTK 4.18 on Linux). Wider than `hides_value`, which judges the text view.
pub fn name_looks_secret(name: &str) -> bool {
    let n = name.to_lowercase();
    ["password", "passcode", "passphrase", "one-time", "one time", "verification code", "security code", "authentication code", "auth code", "sms code", "recovery code", "backup code", "2fa", "mfa", "two-factor", "two factor", "card number", "credit card", "cvv", "cvc", "social security", "ssn"].iter().any(|w| n.contains(w))
        || n.split(|c: char| !c.is_alphanumeric()).any(|w| w == "pin" || w == "otp")
}

/// The value search and suggestions may look at: none for a secret field.
fn searchable_value(n: &Node) -> Option<&str> {
    if hides_value(n) { None } else { n.value.as_deref() }
}

/// 0 = exact match, 1 = prefix match, 2 = substring match (all case-insensitive).
fn match_tier(title: &str, value: Option<&str>, lower_needle: &str) -> Option<u8> {
    let tl = title.trim().to_lowercase();
    let vl = value.map(|v| v.trim().to_lowercase());
    if tl == lower_needle || vl.as_deref() == Some(lower_needle) { return Some(0); }
    if tl.starts_with(lower_needle) || vl.as_deref().is_some_and(|v| v.starts_with(lower_needle)) { return Some(1); }
    if tl.contains(lower_needle) || vl.as_deref().is_some_and(|v| v.contains(lower_needle)) { return Some(2); }
    None
}

/// Optimal string alignment (Damerau-Levenshtein) edit distance in Unicode scalar values,
/// counting adjacent transpositions (e.g. "Svae" -> "Save") as a single edit. Exact up to `max`;
/// once a whole row of the table is past `max` the answer can only be past it too, and some
/// number above `max` is returned at once.
fn edit_distance(a: &str, b: &str, max: usize) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (m, n) = (a.len(), b.len());
    let mut prev2 = vec![0usize; n + 1];
    let mut prev: Vec<usize> = (0..=n).collect();
    let mut cur = vec![0usize; n + 1];
    for i in 1..=m {
        cur[0] = i;
        for j in 1..=n {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut d = (prev[j - 1] + cost).min(cur[j - 1] + 1).min(prev[j] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(prev2[j - 2] + 1);
            }
            cur[j] = d;
        }
        // a value two rows back can still lower the next row (a transposition), so both must be past `max`
        if cur.iter().min().is_some_and(|&m| m > max) && prev.iter().min().is_some_and(|&m| m > max) { return max.saturating_add(1); }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[n]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_naming_a_secret_is_seen_whole_words_for_pin_and_otp() {
        for yes in ["Password", "Account passcode", "PIN", "Enter PIN code", "OTP", "Verification code", "Card number"] {
            assert!(name_looks_secret(yes), "{yes}");
        }
        for no in ["Name", "Opinion", "Spinner", "Hotpot", "", "Notes"] {
            assert!(!name_looks_secret(no), "{no}");
        }
    }

    fn sample() -> Node {
        Node::new("", "AXApplication").with_children(vec![
            Node::new("0", "AXWindow").with_title("Untitled").with_children(vec![
                Node::new("0.0", "AXButton").with_title("Close"),
                Node::new("0.1", "AXTextArea").with_value("hi"),
            ]),
        ])
    }

    #[test]
    fn paths() {
        assert_eq!(parse_path(""), Some(vec![]));
        assert_eq!(parse_path("0.2.1"), Some(vec![0, 2, 1]));
        assert_eq!(parse_path("a.1"), None);
        assert_eq!(child_id("", 3), "3");
        assert_eq!(child_id("3", 1), "3.1");
    }

    #[test]
    fn find_by_role_and_id() {
        let t = sample();
        assert_eq!(t.find_first_role("AXTextArea").unwrap().id, "0.1");
        assert!(t.find_first_role("AXSlider").is_none());
        assert_eq!(t.find_by_id("0.0").unwrap().title, "Close");
        assert!(t.find_by_id("9").is_none());
        assert_eq!(t.find_by_id("").unwrap().role, "AXApplication");
        assert_eq!(t.count(), 4);
    }

    #[test]
    fn assign_ids_follows_position_and_find_matches_title() {
        let mut t = Node::new("x", "AXApplication").with_children(vec![
            Node::new("x", "AXWindow").with_children(vec![
                Node::new("x", "AXGroup"),
                Node::new("x", "AXButton").with_title("OK"),
                Node::new("x", "AXButton").with_title("Cancel"),
            ]),
        ]);
        t.assign_ids();
        assert_eq!(t.id, "");
        assert_eq!(t.find("AXButton", Some("Cancel")).unwrap().id, "0.2");
        assert_eq!(t.find("AXButton", None).unwrap().id, "0.1");
        assert!(t.find("AXButton", Some("Nope")).is_none());
        assert_eq!(t.count(), 5);
    }

    #[test]
    fn render_is_compact() {
        let r = sample().render();
        assert!(r.contains("[0.1] AXTextArea = \"hi\""));
        assert!(r.contains("  [0] AXWindow \"Untitled\""));
        assert_eq!(r.lines().count(), 4);
    }

    #[test]
    fn json_skips_empty_fields() {
        let leaf = serde_json::to_string(&Node::new("0", "AXButton")).unwrap();
        assert_eq!(leaf, r#"{"id":"0","role":"AXButton"}"#);
        let full = serde_json::to_string(&Node::new("1", "AXTextArea").with_title("t").with_value("v")).unwrap();
        assert_eq!(full, r#"{"id":"1","role":"AXTextArea","title":"t","value":"v"}"#);
    }

    #[test]
    fn search_finds_by_text_or_role_with_context_and_a_limit() {
        let t = with_sheet();
        let (h, more) = t.search(Some("ITALIC"), None, 10);
        assert_eq!((h.len(), more), (1, 0));
        assert_eq!(h[0].0.id, "0.1.0");
        assert_eq!(h[0].1, "in AXWindow \"Doc\"", "the group has no title, so the window is the context");
        let (h, more) = t.search(None, Some("AXButton"), 2);
        assert_eq!(h.iter().map(|(n, _)| n.id.as_str()).collect::<Vec<_>>(), ["0.0", "0.1.0"]);
        assert_eq!(more, 2, "Cancel and Go were not listed");
        let (h, _) = t.search(Some("save"), Some("AXSheet"), 5);
        assert_eq!(h.len(), 1);
        assert!(t.search(None, None, 5).0.is_empty(), "no question, no answer");
        assert!(t.search(Some("zzz"), None, 5).0.is_empty());
        let mut v = Node::new("0", "AXTextArea"); v.value = Some("Hello World".into());
        assert_eq!(Node::new("", "AXApplication").with_children(vec![v]).search(Some("world"), None, 5).0.len(), 1, "values are searched too");
    }

    #[test]
    fn search_ranks_exact_before_prefix_and_substring_and_matches_roles_case_insensitively() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title("Form").with_children(vec![
            Node::new("", "AXButton").with_title("Previous Step"),
            Node::new("", "AXButton").with_title("Go to Next Step"),
            Node::new("", "AXButton").with_title("Next Step Details"),
            Node::new("", "AXButton").with_title("Next Step"),
            Node::new("", "AXStaticText").with_value("Next Step"),
        ])]);
        t.assign_ids();
        let (h, more) = t.search(Some("next step"), None, 2);
        assert_eq!(more, 2);
        assert_eq!(h.iter().map(|(n, _)| n.id.as_str()).collect::<Vec<_>>(), ["0.3", "0.4"], "exact matches come first in tree order");
        let (h, _) = t.search(Some("next step"), Some("button"), 5);
        assert_eq!(h.iter().map(|(n, _)| n.id.as_str()).collect::<Vec<_>>(), ["0.3", "0.2", "0.1"], "exact button before prefix before substring");
        let (h, _) = t.search(Some("next step"), Some("AXBUTTON"), 5);
        assert_eq!(h.len(), 3);
        let (h, _) = t.search(Some("next step"), Some("axbutton"), 5);
        assert_eq!(h.len(), 3);
    }

    #[test]
    fn suggest_returns_close_labels_respects_role_and_deduplicates() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title("Form").with_children(vec![
            Node::new("", "AXButton").with_title("Next Step"),
            Node::new("", "AXButton").with_title("Next Step"),
            Node::new("", "AXButton").with_title("Save Draft"),
            Node::new("", "AXTextField").with_title("Postal code"),
            Node::new("", "AXTextField").with_title("Password"),
        ])]);
        t.assign_ids();
        assert_eq!(t.suggest("Nxt Step", None, 3), vec!["Next Step"]);
        assert_eq!(t.suggest("Nxt Step", Some("button"), 3), vec!["Next Step"]);
        assert!(t.suggest("Nxt Step", Some("textfield"), 3).is_empty());
        assert_eq!(t.suggest("Postl code", None, 3), vec!["Postal code"]);
        assert_eq!(t.suggest("Svae Draft", Some("button"), 3), vec!["Save Draft"]);
        assert!(t.suggest("ab", None, 3).is_empty(), "too short to suggest");
        assert!(t.suggest("zzzzzzzzz", None, 3).is_empty());
    }

    #[test]
    fn search_trims_the_query_like_suggest_so_a_padded_exact_label_is_found() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title("Form").with_children(vec![
            Node::new("", "AXButton").with_title("Save as"),
            Node::new("", "AXButton").with_title("Save"),
            Node::new("", "AXButton").with_title(" Cancel "),
        ])]);
        t.assign_ids();
        let (h, _) = t.search(Some(" Save "), None, 5);
        assert_eq!(h.iter().map(|(n, _)| n.id.as_str()).collect::<Vec<_>>(), ["0.1", "0.0"], "padding is ignored and the exact label ranks first");
        let (h, _) = t.search(Some("\tsave\n"), Some("button"), 1);
        assert_eq!(h[0].0.title, "Save");
        // a label with padding of its own is still an exact match for the bare word
        let (h, _) = t.search(Some("cancel"), None, 5);
        assert_eq!(h.len(), 1);
        assert_eq!(match_tier(&h[0].0.title, None, "cancel"), Some(0));
        // a query of only spaces is no text filter: with no role it selects nothing, as an empty one does
        assert!(t.search(Some("   "), None, 5).0.is_empty());
        assert_eq!(t.search(Some("   "), Some("button"), 5).0.len(), 3);
        // and suggest, which trims too, never offers what search already finds
        assert!(t.suggest(" Save ", None, 3).iter().all(|s| s != "Save"));
    }

    #[test]
    fn role_matching_strips_ax_from_both_the_query_and_the_node() {
        assert!(role_matches("AXButton", "button") && role_matches("AXButton", "axbutton"));
        assert!(role_matches("Button", "axbutton") && role_matches("button", "button"));
        assert!(!role_matches("AXButton", "axbuttons") && !role_matches("AXCheckBox", "button"));
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "Button").with_title("Plain")]);
        t.assign_ids();
        assert_eq!(t.search(None, Some("axbutton"), 5).0.len(), 1, "a node role without AX matches a query with it");
    }

    #[test]
    fn bounded_edit_distance_agrees_with_the_full_one_up_to_the_bound() {
        let words = ["", "a", "save", "svae", "sav", "next step", "nxt step", "postal code", "postl cod", "completely different", "éàü", "eau"];
        for a in words {
            for b in words {
                let full = edit_distance(a, b, usize::MAX);
                assert_eq!(full, edit_distance(b, a, usize::MAX), "{a:?} {b:?}");
                for max in 0..4 {
                    let d = edit_distance(a, b, max);
                    if full <= max { assert_eq!(d, full, "{a:?} {b:?} {max}"); } else { assert!(d > max, "{a:?} {b:?} {max}: {d}"); }
                }
            }
        }
        assert_eq!(edit_distance("svae", "save", usize::MAX), 1, "a transposition is one edit");
    }

    #[test]
    fn a_secret_fields_value_is_never_matched_suggested_or_printed() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title("Login").with_children(vec![
            Node::new("", "AXSecureTextField").with_title("Pass").with_value("hunter2"),
            Node::new("", "AXTextField").with_title("Account password").with_value("swordfish"),
            Node::new("", "AXTextField").with_title("").with_value(""),
            Node::new("", "AXCheckBox").with_title("Remember password").with_value("true"),
            Node::new("", "AXTextField").with_title("User").with_value("ada"),
        ])]);
        t.assign_ids();
        for q in ["hunter2", "swordfish", "hunt", "fish"] {
            assert!(t.search(Some(q), None, 5).0.is_empty(), "{q}");
        }
        assert!(t.suggest("huntr2", None, 3).is_empty() && t.suggest("swordfsh", None, 3).is_empty());
        let r = t.render();
        assert!(!r.contains("hunter2") && !r.contains("swordfish"), "{r}");
        assert!(r.contains("\"Pass\" = (secret)") && r.contains("\"Account password\" = (secret)"), "{r}");
        // what is not a field that takes text keeps its value, and an ordinary field's value is still searched
        assert!(r.contains("\"Remember password\" = \"true\"") && r.contains("\"User\" = \"ada\""), "{r}");
        assert_eq!(t.search(Some("ada"), None, 5).0.len(), 1);
        // the field itself is still found by its label
        assert_eq!(t.search(Some("pass"), Some("securetextfield"), 5).0.len(), 1);
    }

    #[test]
    fn suggest_does_no_per_node_work_for_a_query_longer_than_any_label_it_could_be_near() {
        // before the length bound, a 20 000-character miss over these 3000 nodes took minutes in a debug build
        let kids: Vec<Node> = (0..3000).map(|i| Node::new("", "AXButton").with_title(format!("Button number {i} with a fairly long label text here"))).collect();
        let mut t = Node::new("", "AXApplication").with_children(kids);
        t.assign_ids();
        let start = std::time::Instant::now();
        assert!(t.suggest(&"x".repeat(1_000_000), None, 3).is_empty());
        assert!(t.suggest(&"button number 7 with a fairly long label text here ".repeat(40), None, 3).is_empty());
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "took {:?}", start.elapsed());
        // the bound does not lose a near match of ordinary length
        assert_eq!(t.suggest("Buton number 7 with a fairly long label text here", None, 1), vec!["Button number 7 with a fairly long label text here"]);
    }

    fn placed() -> Node {
        let b = |x, y, w, h| Bounds::new(x, y, w, h);
        let mut win = Node::new("0", "AXWindow").with_title("Doc");
        win.bounds = Some(b(100, 100, 600, 400));
        let mut ok = Node::new("0.0", "AXButton").with_title("OK"); ok.bounds = Some(b(600, 450, 80, 30));
        let mut area = Node::new("0.1", "AXScrollArea"); area.bounds = Some(b(110, 140, 580, 300));
        let mut text = Node::new("0.1.0", "AXTextArea"); text.bounds = Some(b(110, 140, 560, 300));
        area.children = vec![text];
        win.children = vec![ok, area];
        Node::new("", "AXApplication").with_children(vec![win])
    }

    #[test]
    fn bounds_helpers() {
        let b = Bounds::new(10, 20, 100, 50);
        assert_eq!(b.center(), (60, 45));
        assert!(b.contains(10, 20) && b.contains(109, 69) && !b.contains(110, 20) && !b.contains(9, 20));
        assert!(b.overlaps(&Bounds::new(100, 60, 50, 50)) && !b.overlaps(&Bounds::new(110, 20, 5, 5)), "touching edges do not overlap");
    }

    #[test]
    fn at_point_finds_the_smallest_element_there() {
        let t = placed();
        assert_eq!(t.at_point(620, 460).unwrap().id, "0.0", "the button");
        assert_eq!(t.at_point(200, 200).unwrap().id, "0.1.0", "the text area inside the scroll area");
        assert_eq!(t.at_point(685, 200).unwrap().id, "0.1", "the scroll area's own strip");
        assert_eq!(t.at_point(105, 105).unwrap().id, "0", "the window's frame");
        assert!(t.at_point(5, 5).is_none(), "outside everything");
        assert!(Node::new("", "AXApplication").at_point(1, 1).is_none(), "no bounds anywhere, no answer");
    }

    #[test]
    fn bounds_show_only_when_asked_and_are_not_sent_when_absent() {
        let t = placed();
        assert!(!t.render_view().contains('@'));
        assert!(t.render_view_with(true).contains("[0.0] AXButton \"OK\" @600,450 80x30"), "{}", t.render_view_with(true));
        assert!(!serde_json::to_string(&sample()).unwrap().contains("bounds"));
        assert!(serde_json::to_string(&t).unwrap().contains(r#""bounds":{"x":100"#));
    }

    fn with_sheet() -> Node {
        Node::new("", "AXApplication").with_children(vec![
            Node::new("0", "AXWindow").with_title("Doc").with_children(vec![
                Node::new("0.0", "AXButton").with_title("Bold"),
                Node::new("0.1", "AXGroup").with_children(vec![Node::new("0.1.0", "AXButton").with_title("Italic")]),
                Node::new("0.2", "AXSheet").with_title("Save").with_children(vec![
                    Node::new("0.2.0", "AXTextField").with_title("Name"),
                    Node::new("0.2.1", "AXButton").with_title("Cancel"),
                ]),
            ]),
            Node::new("1", "AXWindow").with_title("Other").with_children(vec![Node::new("1.0", "AXButton").with_title("Go")]),
        ])
    }

    #[test]
    fn dialog_scoped_keeps_the_path_and_the_dialog_and_counts_the_rest() {
        let t = with_sheet();
        let d = t.dialog_scoped().expect("a sheet is open");
        assert_eq!(d.children.len(), 1, "the other window is gone");
        assert_eq!(d.collapsed, 2, "the other window and its button");
        let w = &d.children[0];
        assert_eq!(w.id, "0");
        assert_eq!(w.children.len(), 1, "only the sheet is kept in the window");
        assert_eq!(w.collapsed, 3, "Bold, the group and Italic");
        let sheet = &w.children[0];
        assert_eq!(sheet.id, "0.2");
        assert_eq!(sheet.children.len(), 2);
        assert!(sheet.note.as_deref().unwrap().contains("dialog open"));
        assert_eq!(d.find_by_id("0.2.1").unwrap().title, "Cancel", "ids still mean the same elements");
        assert!(d.render().contains("-- dialog open"));
    }

    #[test]
    fn find_by_id_finds_a_node_whose_earlier_siblings_were_left_out() {
        // a list whose rows 0..=4 were not read: the kept row has id "0.5" but is the only child
        let t = Node::new("", "AXApplication").with_children(vec![
            Node::new("0", "AXList").with_children(vec![Node::new("0.5", "AXRow").with_title("kept")]),
        ]);
        assert_eq!(t.find_by_id("0.5").unwrap().title, "kept");
        assert!(t.find_by_id("0.0").is_none(), "a row that was not read is not there");
    }

    #[test]
    fn dialog_scoped_is_none_without_a_dialog_and_leaves_the_original_alone() {
        assert!(sample().dialog_scoped().is_none());
        let t = with_sheet();
        let n = t.count();
        let _ = t.dialog_scoped();
        assert_eq!(t.count(), n);
    }

    fn with_modal_window() -> Node {
        // what Linux and Windows give: the dialog is a window of its own (a sibling of the main window under the
        // application on Linux, a child of the window that owns it on Windows), still a window by role
        Node::new("", "AXApplication").with_children(vec![
            Node::new("0", "AXWindow").with_title("Doc").with_children(vec![
                Node::new("0.0", "AXButton").with_title("Bold"),
                Node::new("0.1", "AXWindow").with_title("Confirm").with_modal().with_children(vec![
                    Node::new("0.1.0", "AXStaticText").with_title("Discard changes?"),
                    Node::new("0.1.1", "AXButton").with_title("OK"),
                ]),
            ]),
            Node::new("1", "AXWindow").with_title("Palette").with_children(vec![Node::new("1.0", "AXButton").with_title("Go")]),
        ])
    }

    #[test]
    fn a_modal_window_scopes_like_a_sheet_and_keeps_its_window_role() {
        let t = with_modal_window();
        let d = t.dialog_scoped().expect("a modal window is open");
        assert_eq!(d.collapsed, 2, "the palette window and its button");
        let owner = &d.children[0];
        assert_eq!((owner.id.as_str(), owner.collapsed), ("0", 1), "Bold is counted");
        let dialog = &owner.children[0];
        assert_eq!((dialog.id.as_str(), dialog.role.as_str(), dialog.children.len()), ("0.1", "AXWindow", 2));
        assert_eq!(dialog.note.as_deref(), Some(crate::DIALOG_SCOPED_NOTE));
        assert!(d.render().contains("-- dialog open"), "{}", d.render());
        assert!(d.render().contains("AXWindow \"Doc\" (+1 hidden)"), "{}", d.render());
        assert_eq!(d.find_by_id("0.1.1").unwrap().title, "OK", "ids are the full tree's");
    }

    #[test]
    fn what_a_hidden_window_had_already_folded_away_is_counted_too() {
        let mut main = Node::new("0", "AXWindow").with_title("Doc").with_children(vec![
            Node::new("0.0", "AXButton").with_title("Bold"),
            Node::new("0.1", "AXList").with_title("Rows").with_children(vec![Node::new("0.1.289", "AXGroup").with_title("Row 289")]),
        ]);
        main.children[1].collapsed = 289; // the compact read kept one row of 290
        let t = Node::new("", "AXApplication").with_children(vec![
            main,
            Node::new("1", "AXWindow").with_title("Confirm").with_modal().with_children(vec![Node::new("1.0", "AXButton").with_title("OK")]),
        ]);
        let d = t.dialog_scoped().unwrap();
        // the window, Bold, the list, the one row read and the 289 it folded away
        assert_eq!(d.collapsed, 1 + 1 + 1 + 1 + 289);
        assert!(d.render().contains("AXApplication (+293 hidden)"), "{}", d.render());
    }

    #[test]
    fn a_window_that_is_not_modal_is_just_a_window() {
        let mut t = with_modal_window();
        t.children[0].children[1].modal = false;
        assert!(t.dialog_scoped().is_none());
    }

    #[test]
    fn of_several_modal_windows_the_last_listed_is_the_one_in_front() {
        let t = Node::new("", "AXApplication").with_children(vec![
            Node::new("0", "AXWindow").with_title("Doc").with_children(vec![Node::new("0.0", "AXButton").with_title("Bold")]),
            Node::new("1", "AXWindow").with_title("Settings").with_modal().with_children(vec![Node::new("1.0", "AXButton").with_title("Advanced")]),
            Node::new("2", "AXWindow").with_title("Really?").with_modal().with_children(vec![Node::new("2.0", "AXButton").with_title("Yes")]),
        ]);
        let d = t.dialog_scoped().unwrap();
        assert_eq!(d.children.len(), 1);
        assert_eq!(d.children[0].title, "Really?");
        assert_eq!(d.collapsed, 4, "the document, Bold, Settings and Advanced");
    }

    #[test]
    fn a_modal_window_wins_over_a_sheet_and_the_flag_is_not_sent_when_false() {
        let t = Node::new("", "AXApplication").with_children(vec![
            Node::new("0", "AXWindow").with_children(vec![Node::new("0.0", "AXSheet").with_title("Sheet")]),
            Node::new("1", "AXWindow").with_title("Modal").with_modal(),
        ]);
        assert_eq!(t.dialog_scoped().unwrap().children[0].title, "Modal");
        assert!(!serde_json::to_string(&sample()).unwrap().contains("modal"));
        let json = serde_json::to_string(&Node::new("0", "AXWindow").with_modal()).unwrap();
        assert!(json.contains(r#""modal":true"#), "{json}");
        let back: Node = serde_json::from_str(&json).unwrap();
        assert!(back.modal);
        let old: Node = serde_json::from_str(r#"{"id":"0","role":"AXWindow"}"#).unwrap();
        assert!(!old.modal, "an older daemon does not send it");
    }

    #[test]
    fn note_is_not_sent_when_absent() {
        assert!(!serde_json::to_string(&sample()).unwrap().contains("note"));
    }

    fn with_menus() -> Node {
        Node::new("", "AXApplication").with_children(vec![
            Node::new("0", "AXMenuBar").with_children(vec![
                Node::new("0.0", "AXMenuBarItem").with_title("File").with_children(vec![
                    Node::new("0.0.0", "AXMenu").with_children(vec![
                        Node::new("0.0.0.0", "AXMenuItem").with_title("Open"),
                        Node::new("0.0.0.1", "AXMenuItem").with_title("Recent").with_children(vec![
                            Node::new("0.0.0.1.0", "AXMenu").with_children(vec![
                                Node::new("0.0.0.1.0.0", "AXMenuItem").with_title("a.txt"),
                            ]),
                        ]),
                    ]),
                ]),
            ]),
            Node::new("1", "AXWindow").with_children(vec![Node::new("1.0", "AXButton").with_title("OK")]),
        ])
    }

    #[test]
    fn compact_closes_menus_but_keeps_everything_else_and_all_ids() {
        let t = with_menus();
        let c = t.compact();
        assert_eq!(c.count(), 6, "app, bar, item, menu, window, button");
        let menu = c.find_by_id("0.0.0").unwrap();
        assert_eq!(menu.role, "AXMenu");
        assert!(menu.children.is_empty());
        assert_eq!(menu.collapsed, 4, "Open, Recent, the submenu and a.txt");
        assert_eq!(c.find_by_id("0.0").unwrap().title, "File");
        assert_eq!(c.find_by_id("1.0").unwrap().title, "OK");
        assert_eq!(t.count(), 10, "compact must not change the original");
        assert!(c.render().contains("[0.0.0] AXMenu (+4 hidden)"));
    }

    #[test]
    fn compact_of_a_tree_without_menus_is_the_same_tree() {
        assert_eq!(sample().compact(), sample());
    }

    #[test]
    fn collapsed_is_not_sent_when_zero() {
        assert!(!serde_json::to_string(&sample()).unwrap().contains("collapsed"));
        assert!(serde_json::to_string(&with_menus().compact()).unwrap().contains(r#""collapsed":4"#));
    }

    #[test]
    fn view_drops_lines_that_say_nothing_but_keeps_every_id() {
        let mut t = Node::new("", "AXApplication").with_children(vec![
            Node::new("", "AXWindow").with_children(vec![
                Node::new("", "AXScrollArea").with_children(vec![
                    Node::new("", "AXGroup").with_children(vec![
                        Node::new("", "AXButton").with_title("Go"),
                        Node::new("", "AXStaticText").with_value("hello"),
                        Node::new("", "AXImage"),
                    ]),
                ]),
            ]),
        ]);
        t.assign_ids();
        let v = t.render_view();
        assert_eq!(v, "[] AXApplication\n  [0.0.0.0] AXButton \"Go\"\n  [0.0.0.1] AXStaticText = \"hello\"\n");
        assert_eq!(t.render().lines().count(), 7, "the full render is unchanged");
    }

    fn sidebar_row(i: usize, name: &str) -> Node {
        Node::new("", "AXRow").with_children(vec![Node::new("", "AXCell").with_children(vec![
            Node::new("", "AXStaticText").with_value(name),
            Node::new("", "AXImage").with_title(format!("icon {i}")),
        ])])
    }

    #[test]
    fn a_row_of_plain_cells_reads_on_one_line_and_keeps_the_ids_of_what_can_be_acted_on() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXOutline").with_children(vec![
            sidebar_row(0, "Shared"),
            Node::new("", "AXRow").with_children(vec![Node::new("", "AXCell").with_children(vec![
                Node::new("", "AXTextField").with_value("a.png"),
                Node::new("", "AXStaticText").with_value("335 KB"),
            ])]),
        ])]);
        t.assign_ids();
        let v = t.render_view();
        assert!(v.contains("[0.0] AXRow: \"Shared\", AXImage \"icon 0\"\n"), "{v}");
        assert!(v.contains("[0.1] AXRow: [0.1.0.0] AXTextField = \"a.png\", \"335 KB\"\n"), "the field keeps its id: {v}");
        assert!(!v.contains("AXCell"), "{v}");
        assert!(t.render().contains("[0.0.0.0] AXStaticText"), "the full render is unchanged");
    }

    #[test]
    fn rows_that_hold_structure_or_were_cut_are_not_folded() {
        let nested = Node::new("", "AXRow").with_children(vec![Node::new("", "AXOutline").with_children(vec![sidebar_row(0, "x")])]);
        assert!(!nested.foldable());
        let mut cut = sidebar_row(0, "x");
        cut.children[0].children[1].collapsed = 3;
        assert!(!cut.foldable(), "a hidden marker must stay visible");
        assert!(!Node::new("", "AXGroup").foldable());
        assert!(!Node::new("", "AXRow").foldable(), "an empty row has nothing to fold");
    }

    #[test]
    fn view_keeps_a_hidden_marker_even_on_an_unlabelled_node() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXMenu")]);
        t.children[0].collapsed = 3;
        t.assign_ids();
        assert!(t.render_view().contains("[0] AXMenu (+3 hidden)"));
    }

    #[test]
    fn limited_says_how_much_it_cut() {
        let mut t = with_menus();
        t.assign_ids();
        let l = t.limited(1);
        assert_eq!(l.find_by_id("0").unwrap().collapsed, 6, "the menu bar's six descendants");
        assert_eq!(l.count() + l.children.iter().map(|c| c.collapsed).sum::<usize>(), t.count());
    }

    #[test]
    fn quote_escapes_only_what_breaks_a_line() {
        assert_eq!(quote("a b"), "\"a b\"");
        assert_eq!(quote("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote("a\\b"), "\"a\\\\b\"");
        assert_eq!(quote("l1\nl2\t"), "\"l1\\nl2\\t\"");
        assert_eq!(quote("Screenshot 11.47.08\u{202f}PM"), "\"Screenshot 11.47.08\u{202f}PM\"", "unicode stays as it is");
        assert_eq!(quote("\u{7}"), "\"\\u{7}\"");
        // characters that hide or reorder text are shown as what they are
        assert_eq!(quote("a\u{202e}b"), "\"a\\u{202e}b\"", "bidi override");
        assert_eq!(quote("a\u{2028}b"), "\"a\\u{2028}b\"", "line separator");
        assert_eq!(quote("a\u{200b}b"), "\"a\\u{200b}b\"", "zero-width space");
        assert_eq!(quote("\u{feff}x"), "\"\\u{feff}x\"", "byte order mark");
        assert_eq!(quote("a\u{e000}"), "\"a\\u{e000}\"", "private use");
        // and ordinary text is not
        assert_eq!(quote("e\u{301} \u{65e5}\u{672c} \u{1f600}"), "\"e\u{301} \u{65e5}\u{672c} \u{1f600}\"");
    }

    #[test]
    fn snippet_keeps_tail() {
        assert_eq!(snippet("abcdef", 3), "…def");
        assert_eq!(snippet("ab", 3), "ab");
    }

    fn counter() -> impl FnMut(&str) -> String {
        let mut seen: Vec<String> = vec![];
        move |p: &str| {
            let i = seen.iter().position(|s| s == p).unwrap_or_else(|| { seen.push(p.to_string()); seen.len() - 1 });
            format!("e{}", i + 1)
        }
    }

    #[test]
    fn short_and_long_roles_round_trip_and_leave_foreign_roles_alone() {
        for (long, short) in [("AXButton", "Button"), ("AXTextField", "TextField"), ("AXApplication", "Application"), ("Unknown", "Unknown"), ("AX", "AX"), ("AXlower", "AXlower"), ("AXAXOdd", "AXAXOdd")] {
            assert_eq!(short_role(long), short, "{long}");
        }
        assert_eq!(long_role("Button"), "AXButton");
        assert_eq!(long_role("AXButton"), "AXButton");
        assert_eq!(long_role("button"), "button", "a lower-case word is not a role of ours");
        assert_eq!(long_role(""), "");
        for r in ["AXButton", "AXScrollArea", "AXPopUpButton"] { assert_eq!(long_role(short_role(r)), r); }
    }

    #[test]
    fn the_compact_view_says_what_the_canonical_one_says_with_short_names() {
        let mut t = sample();
        t.assign_ids();
        let mut n = counter();
        let c = t.render_view_in(false, &mut Fmt::compact(&mut n));
        assert_eq!(c, "e1 Application\n e2 Window \"Untitled\"\n  e3 Button \"Close\"\n  e4 TextArea = \"hi\"\n");
        assert_eq!(t.render_view(), "[] AXApplication\n  [0] AXWindow \"Untitled\"\n    [0.0] AXButton \"Close\"\n    [0.1] AXTextArea = \"hi\"\n", "the canonical form is untouched");
    }

    #[test]
    fn a_folded_row_names_the_row_before_its_cells_and_joins_cells_tightly() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXTable").with_children(vec![
            Node::new("", "AXRow").with_children(vec![
                Node::new("", "AXCell").with_children(vec![Node::new("", "AXTextField").with_value("a.txt")]),
                Node::new("", "AXCell").with_children(vec![Node::new("", "AXStaticText").with_value("1 KB")]),
            ]),
        ])]);
        t.assign_ids();
        let mut n = counter();
        let c = t.render_view_in(false, &mut Fmt::compact(&mut n));
        assert_eq!(c, "e1 Application\n e2 Row: e3 TextField = \"a.txt\",\"1 KB\"\n");
        assert!(t.render_view().contains("[0.0] AXRow: [0.0.0.0] AXTextField = \"a.txt\", \"1 KB\""), "{}", t.render_view());
    }

    #[test]
    fn a_closed_menu_folds_into_its_menu_bar_item_in_the_compact_view_only() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXMenuBarItem").with_title("File").with_children(vec![
            Node::new("", "AXMenu").with_children(vec![Node::new("", "AXMenuItem").with_title("New"), Node::new("", "AXMenuItem").with_title("Open")]),
        ])]);
        t.assign_ids();
        let closed = t.compact();
        let mut n = counter();
        assert_eq!(closed.render_view_in(false, &mut Fmt::compact(&mut n)), "e1 Application\n e2 MenuBarItem \"File\" (+2 hidden)\n");
        assert!(closed.render_view().contains("[0.0] AXMenu (+2 hidden)"));
        // an open menu is not folded
        let mut n = counter();
        let open = t.render_view_in(false, &mut Fmt::compact(&mut n));
        assert!(open.contains("MenuItem \"New\"") && !open.contains("hidden"), "{open}");
    }
}
