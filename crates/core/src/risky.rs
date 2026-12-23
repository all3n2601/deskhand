//! The risky-action gate's matcher: does a control's label mean Send, Delete, Buy, Pay, Submit ...?
//!
//! **This is a heuristic, not a security boundary.** It reads the label an app chose to show, so an
//! app (or a page) that wants a button to be unrecognised can call it anything, and a harmless button
//! can be caught by an innocent word. What it is for: stopping an honest agent from pressing the one
//! button in a window whose label says it cannot be taken back, when the person asked not to allow that.
//!
//! How a label is matched:
//! 1. It is folded: lower case; accents removed; look-alike letters from other scripts (Cyrillic and
//!    Greek homoglyphs, full-width and mathematical letters, small capitals, circled letters) turned into
//!    the Latin letter they imitate; invisible characters (zero-width, soft hyphen, bidi controls) taken
//!    out, and also tried as a space, so neither `De<ZWSP>lete` nor `Delete<ZWSP>all` slips through.
//! 2. It is cut into words at anything that is not a letter or digit.
//! 3. A rule matches when its words appear next to each other, as whole words: `Send` matches `Send now`
//!    and `Send...`; it does not match `Sender`, `Sent` or `Undelete`. Rules in languages without word
//!    spaces (Chinese, Japanese) match anywhere in the text.
//!
//! Known limits, on purpose: camelCase is not split (`SendButton` is one word); a hyphen is a word break,
//! so `Post-it` is caught; negations are not understood (`Don't delete` is caught); only the label is
//! read, never what the button is for, so `OK` in a dialog titled "Delete 3 files?" passes; and a key
//! press (Return on a default button) never reaches the gate at all.
use crate::Node;

/// What to do when an element's label means something that cannot be taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RiskyMode {
    /// Today's behaviour: no check.
    #[default]
    Allow,
    /// Refuse a press or perform on such an element (`risky_blocked`).
    Deny,
    /// Park the press and ask the person (`approval_required`): it runs only once they approve exactly that
    /// action. With nobody connected to ask it is refused (`approval_denied`), so it fails closed (R4.2).
    Ask,
}

impl RiskyMode {
    /// `allow`, `ask` or `deny`.
    pub fn parse(s: &str) -> Option<Self> {
        match s { "allow" => Some(Self::Allow), "ask" => Some(Self::Ask), "deny" => Some(Self::Deny), _ => None }
    }
    /// The word `parse` reads.
    pub fn as_str(self) -> &'static str {
        match self { Self::Allow => "allow", Self::Ask => "ask", Self::Deny => "deny" }
    }
}

/// The rules, already folded: each is a phrase of lower-case ASCII words (or, for CJK, a fragment).
/// What the gate says is the first entry of the rule that matched.
const RULES: &[&str] = &[
    // English
    "send", "delete", "erase", "purchase", "buy", "pay", "submit", "post", "transfer", "checkout",
    "confirm payment", "confirm order", "place order",
    "empty trash", "empty bin", "move to trash", "move to bin",
    "format disk", "format drive", "format volume", "format card", "format partition", "format usb", "format storage",
    // Spanish, French, German, Italian, Portuguese, Dutch (accents folded)
    "enviar", "eliminar", "borrar", "comprar", "pagar", "publicar",
    "envoyer", "supprimer", "effacer", "acheter", "payer", "publier",
    "senden", "absenden", "loschen", "kaufen", "bezahlen", "veroffentlichen",
    "invia", "elimina", "cancella", "acquista", "paga", "pubblica",
    "excluir", "apagar",
    "verzenden", "verwijderen", "kopen", "betalen",
];

/// Rules for scripts written without spaces: matched anywhere in the folded text.
const CJK_RULES: &[&str] = &["送信", "削除", "購入", "支払", "发送", "發送", "删除", "刪除", "购买", "購買", "支付", "提交", "发布", "發布", "送出"];

/// Why a label was caught.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskyHit {
    /// The rule that matched (what the refusal names).
    pub rule: &'static str,
    /// The label it matched in, as the app wrote it (not folded), cut to a readable length.
    pub label: String,
}

impl RiskyHit {
    /// A sentence for the refusal. The label is quoted with `quote`, which escapes anything unprintable.
    pub fn explain(&self) -> String {
        format!("the element's label {} matches the risky-action rule {:?}", crate::quote(&self.label), self.rule)
    }
}

/// A look-alike for a letter in another script, or a styled letter; `None` = leave as it is.
fn confusable(c: char) -> Option<char> {
    Some(match c {
        // Cyrillic (after lower-casing)
        'а' => 'a', 'в' => 'b', 'е' => 'e', 'к' => 'k', 'м' => 'm', 'н' => 'h', 'о' => 'o', 'р' => 'p', 'с' => 'c', 'т' => 't', 'у' => 'y', 'х' => 'x',
        'і' => 'i', 'ј' => 'j', 'ѕ' => 's', 'ԁ' => 'd', 'һ' => 'h', 'ԛ' => 'q', 'ԝ' => 'w', 'ё' => 'e', 'ӏ' => 'l',
        // Greek
        'α' => 'a', 'ε' => 'e', 'ι' => 'i', 'ο' => 'o', 'ρ' => 'p', 'υ' => 'u', 'ν' => 'v', 'τ' => 't', 'κ' => 'k', 'χ' => 'x', 'η' => 'n',
        // Latin look-alikes
        'ı' => 'i', 'ɡ' => 'g', 'ſ' => 's',
        // small capitals
        'ᴀ' => 'a', 'ʙ' => 'b', 'ᴄ' => 'c', 'ᴅ' => 'd', 'ᴇ' => 'e', 'ꜰ' => 'f', 'ɢ' => 'g', 'ʜ' => 'h', 'ɪ' => 'i', 'ᴊ' => 'j', 'ᴋ' => 'k',
        'ʟ' => 'l', 'ᴍ' => 'm', 'ɴ' => 'n', 'ᴏ' => 'o', 'ᴘ' => 'p', 'ʀ' => 'r', 'ꜱ' => 's', 'ᴛ' => 't', 'ᴜ' => 'u', 'ᴠ' => 'v', 'ᴡ' => 'w',
        'ʏ' => 'y', 'ᴢ' => 'z',
        // accented Latin letters (precomposed)
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c', 'ď' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' => 'i',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ŕ' | 'ř' => 'r', 'ś' | 'š' | 'ş' => 's', 'ť' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => 'u',
        'ý' | 'ÿ' => 'y', 'ź' | 'ż' | 'ž' => 'z',
        // full-width Latin
        '\u{ff41}'..='\u{ff5a}' => char::from(b'a' + (c as u32 - 0xff41) as u8),
        // mathematical bold / italic / script / fraktur / double-struck / sans / monospace letters
        '\u{1d400}'..='\u{1d6a3}' => {
            let i = (c as u32 - 0x1d400) % 52;
            if i < 26 { char::from(b'a' + i as u8) } else { char::from(b'a' + (i - 26) as u8) }
        }
        // circled letters
        '\u{24b6}'..='\u{24cf}' => char::from(b'a' + (c as u32 - 0x24b6) as u8),
        '\u{24d0}'..='\u{24e9}' => char::from(b'a' + (c as u32 - 0x24d0) as u8),
        _ => return None,
    })
}

/// Characters with no width or no meaning of their own, which a label can carry to split a word.
fn invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180e}'
        | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}'
        | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{e0000}'..='\u{e007f}')
}

/// Combining marks: the accent half of an accented letter written in two parts.
fn combining(c: char) -> bool { matches!(c, '\u{300}'..='\u{36f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}') }

/// Lower case, accents and look-alikes folded, invisible characters either removed or (with `gap`) a space.
fn fold(s: &str, gap: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if combining(c) { continue; }
        if invisible(c) {
            if gap { out.push(' '); }
            continue;
        }
        for l in c.to_lowercase() {
            match l {
                'ß' => out.push_str("ss"),
                'æ' => out.push_str("ae"),
                l => out.push(confusable(l).or_else(|| confusable(c)).unwrap_or(l)),
            }
        }
    }
    out
}

/// Whether the words of `rule` appear in a row among `words`.
fn has_phrase(words: &[&str], rule: &str) -> bool {
    let r: Vec<&str> = rule.split(' ').collect();
    words.windows(r.len()).any(|w| w == r.as_slice())
}

fn match_folded(text: &str) -> Option<&'static str> {
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    RULES.iter().copied().find(|r| has_phrase(&words, r))
        .or_else(|| CJK_RULES.iter().copied().find(|r| text.contains(r)))
}

/// The rule a label matches, if any.
pub fn risky_label(label: &str) -> Option<&'static str> {
    match_folded(&fold(label, false)).or_else(|| match_folded(&fold(label, true)))
}

/// Roles where a click does nothing that could be a send or a delete: structure, and text entry (a chat box
/// titled "Send a message" is something to click into, not to press).
const HARMLESS_ROLES: &[&str] = &[
    "AXApplication", "AXWindow", "AXSheet", "AXDialog", "AXPopover", "AXMenu", "AXMenuBar", "AXMenuBarItem", "AXScrollArea",
    "AXToolbar", "AXTabGroup", "AXSplitGroup", "AXList", "AXTable", "AXOutline", "AXTextField", "AXTextArea", "AXSecureTextField",
    "AXSearchField", "AXComboBox", "AXSlider", "AXScrollBar", "AXFileInput",
    // the window of text read from pixels: structure. Each text in it (`AXPixelText`) is judged on its own.
    "AXPixelRegion",
];

/// How deep below an unlabelled control its text is looked for, and how many pieces are read: a button with
/// no title of its own usually holds a text child ("Send") or an image with a label.
const LABEL_DEPTH: usize = 2;
const LABEL_PIECES: usize = 8;

fn collect(n: &Node, depth: usize, out: &mut Vec<String>) {
    if out.len() >= LABEL_PIECES { return; }
    if !n.title.is_empty() { out.push(n.title.clone()); }
    // the value of a text-entry control is what the person typed, not a label
    if !HARMLESS_ROLES.contains(&n.role.as_str()) {
        if let Some(v) = n.value.as_ref().filter(|_| depth > 0) { if v.chars().count() <= 80 { out.push(v.clone()); } }
    }
    if depth < LABEL_DEPTH {
        for c in &n.children { collect(c, depth + 1, out); }
    }
}

/// Whether pressing or performing on this element is risky, judged on its own label (and, when it has none, the
/// text inside it). Opening a submenu, and pressing structure or text entry, are never risky.
pub fn risky_node(n: &Node) -> Option<RiskyHit> {
    if HARMLESS_ROLES.contains(&n.role.as_str()) { return None; }
    // a menu item that opens a submenu only opens it
    if n.children.iter().any(|c| c.role == "AXMenu") { return None; }
    let mut pieces = vec![];
    if n.title.is_empty() { collect(n, 0, &mut pieces); } else { pieces.push(n.title.clone()); }
    pieces.into_iter().find_map(|p| {
        risky_label(&p).map(|rule| RiskyHit { rule, label: p.chars().take(60).collect() })
    })
}

/// A menu choice, judged by the title of the item chosen (a submenu is never chosen, only opened).
pub fn risky_title(title: &str) -> Option<RiskyHit> {
    risky_label(title).map(|rule| RiskyHit { rule, label: title.chars().take(60).collect() })
}

/// What is under a screen point, as far as the gate can tell. It fails closed: anything it cannot place is
/// `Unplaced`, which the engine refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointRisk {
    /// The element there (or a control around it, or one overlapping it) is risky.
    Risky(RiskyHit),
    /// Every control that holds the point was judged, and none is risky.
    Clear,
    /// The positions the app reports cannot say what a press at the point would hit; why, in a few words.
    Unplaced(&'static str),
}

/// Every node with a position that holds the point, wherever it sits in the tree (siblings may overlap, and a
/// child may stick out of its parent).
fn holders<'a>(n: &'a Node, x: i32, y: i32, out: &mut Vec<&'a Node>) {
    if n.bounds.is_some_and(|b| b.contains(x, y)) { out.push(n); }
    for c in &n.children { holders(c, x, y, out); }
}

fn is_interactive(n: &Node) -> bool { crate::INTERACTIVE_ROLES.contains(&n.role.as_str()) }
fn any_bounds(n: &Node) -> bool { n.bounds.is_some() || n.children.iter().any(any_bounds) }

/// A node with no position that could be what a press hits: one that offers a press (an interactive role; the
/// tree carries no list of actions, so the role is what says so) or whose label the gate would flag.
fn unplaced_suspect(n: &Node) -> bool {
    (n.bounds.is_none() && (is_interactive(n) || risky_node(n).is_some())) || n.children.iter().any(unplaced_suspect)
}

/// Whether a press at a screen point would hit something risky, judged the way the id gate judges an element:
/// `risky_node` on EVERY element that holds the point (overlapping siblings, containers and the smallest one
/// alike; structural roles are skipped by `risky_node` itself). Fails closed (`Unplaced`) when it cannot tell:
/// the app reports no positions, an element with no position could be what is under the point (it offers a
/// press or its label is risky), or the point is inside nothing the app reports.
pub fn risky_at_point(tree: &Node, x: i32, y: i32) -> PointRisk {
    if !any_bounds(tree) { return PointRisk::Unplaced("the app reports no positions"); }
    if unplaced_suspect(tree) { return PointRisk::Unplaced("some of the app's controls report no position"); }
    let mut held = vec![];
    holders(tree, x, y, &mut held);
    if held.is_empty() { return PointRisk::Unplaced("the point is inside none of the windows or elements the app reports"); }
    // an element under the point whose contents were not all read (rows scrolled away, a closed menu, the depth
    // or node limit) may hold the control the press would hit
    if held.iter().any(|n| n.collapsed > 0) { return PointRisk::Unplaced("part of the app under that point was not read (it says `+N hidden`)"); }
    held.into_iter().find_map(risky_node).map_or(PointRisk::Clear, PointRisk::Risky)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(label: &str) -> Option<&'static str> { risky_label(label) }

    #[test]
    fn a_point_over_something_only_partly_read_is_refused_not_cleared() {
        use crate::{Bounds, Node};
        let mut list = Node::new("0", "AXList");
        list.bounds = Some(Bounds::new(0, 0, 100, 100));
        let mut ok = Node::new("0.0", "AXButton").with_title("Open");
        ok.bounds = Some(Bounds::new(0, 0, 100, 20));
        list.children = vec![ok];
        let tree = |collapsed: usize| { let mut l = list.clone(); l.collapsed = collapsed; Node::new("", "AXApplication").with_children(vec![l]) };
        assert_eq!(risky_at_point(&tree(0), 10, 10), PointRisk::Clear, "everything under the point was read");
        assert!(matches!(risky_at_point(&tree(40), 10, 10), PointRisk::Unplaced(m) if m.contains("not read")), "40 rows were not read");
        assert!(matches!(risky_at_point(&tree(40), 10, 90), PointRisk::Unplaced(_)), "even where the read part shows nothing");
    }

    #[test]
    fn the_listed_words_are_caught_in_any_case_and_with_company() {
        for (label, expect) in [
            ("Send", "send"), ("SEND", "send"), ("send now", "send"), ("Send…", "send"), ("Reply & Send", "send"),
            ("Delete", "delete"), ("Delete All", "delete"), ("Move to Trash / Delete", "delete"), ("Erase Disk", "erase"),
            ("Purchase", "purchase"), ("Buy Now", "buy"), ("Pay $4.99", "pay"), ("Submit Review", "submit"),
            ("Post", "post"), ("Transfer funds", "transfer"), ("Confirm Payment", "confirm payment"),
            ("Place order", "place order"), ("Empty Trash…", "empty trash"), ("Move to Trash", "move to trash"), ("Move to Bin", "move to bin"), ("Format Disk…", "format disk"),
            ("Format USB drive", "format usb"),
        ] {
            assert_eq!(rule(label), Some(expect), "{label:?}");
        }
    }

    #[test]
    fn near_misses_and_other_meanings_are_not_caught() {
        for label in [
            "Sender", "Senders", "Sent", "Sending", "Resend later", "Undelete", "Deleted Items", "Postpone", "Poster", "Compost",
            "Payment Methods", "Payable", "Transferring", "Buyer", "Submitted", "Format", "Format Painter", "Formatting",
            "Confirm", "Confirm password", "Cancel", "OK", "Close", "Open", "Save", "Reply", "Compose", "Trash", "Empty", "Erased files",
            "Disk Utility", "", "   ", "Purchases", "Checkouts",
        ] {
            assert_eq!(rule(label), None, "{label:?}");
        }
    }

    #[test]
    fn look_alike_letters_from_other_scripts_do_not_hide_a_word() {
        for (label, expect) in [
            ("Dеlete", "delete"),                // Cyrillic е
            ("Ѕend", "send"),                    // Cyrillic Ѕ
            ("Sеnd", "send"),
            ("Рау", "pay"),                      // Cyrillic Р, а, у
            ("ВUY", "buy"),                      // Cyrillic В
            ("Ｄｅｌｅｔｅ", "delete"),            // full width
            ("𝐒𝐞𝐧𝐝", "send"),                    // mathematical bold
            ("𝘿𝙚𝙡𝙚𝙩𝙚", "delete"),                // mathematical sans bold italic
            ("ⓢⓔⓝⓓ", "send"),                    // circled
            ("ꜱᴇɴᴅ", "send"),                    // small capitals
            ("Dēlete", "delete"),                // accent
            ("Dele\u{0301}te", "delete"),        // decomposed accent
        ] {
            assert_eq!(rule(label), Some(expect), "{label:?}");
        }
        // a Greek omicron is an o, not an e: that is not "send"
        assert_eq!(rule("Sοnd"), None);
    }

    #[test]
    fn invisible_characters_neither_split_a_word_nor_join_two() {
        assert_eq!(rule("De\u{200b}lete"), Some("delete"), "zero width space inside");
        assert_eq!(rule("Se\u{ad}nd"), Some("send"), "soft hyphen inside");
        assert_eq!(rule("\u{202e}dnes\u{202c}"), None, "reversed text is not the word (the person sees `send` but it is not matched by reading it backwards)");
        assert_eq!(rule("Del\u{2060}ete"), Some("delete"));
        assert_eq!(rule("Delete\u{200b}all"), Some("delete"), "used as a space between two words");
        assert_eq!(rule("Send\u{feff}Now"), Some("send"));
    }

    #[test]
    fn other_languages_and_scripts() {
        for (label, expect) in [
            ("Enviar", "enviar"), ("Eliminar", "eliminar"), ("Comprar ahora", "comprar"), ("Envoyer", "envoyer"), ("Supprimer", "supprimer"),
            ("Löschen", "loschen"), ("Loschen", "loschen"), ("Lo\u{308}schen", "loschen"), ("Senden", "senden"), ("Jetzt kaufen", "kaufen"),
            ("Acquista", "acquista"), ("Excluir", "excluir"), ("Verwijderen", "verwijderen"),
            ("送信", "送信"), ("メールを削除", "削除"), ("发送", "发送"), ("立即购买", "购买"),
        ] {
            assert_eq!(rule(label), Some(expect), "{label:?}");
        }
    }

    #[test]
    fn documented_limits_are_the_behaviour() {
        assert_eq!(rule("SendButton"), None, "camelCase is one word");
        assert_eq!(rule("Post-it"), Some("post"), "a hyphen is a word break");
        assert_eq!(rule("Don't delete"), Some("delete"), "negation is not understood");
    }

    fn button(title: &str) -> Node { Node::new("0", "AXButton").with_title(title) }

    #[test]
    fn a_node_is_judged_by_its_title() {
        let hit = risky_node(&button("Send")).unwrap();
        assert_eq!(hit.rule, "send");
        assert_eq!(hit.label, "Send");
        assert!(hit.explain().contains("\"Send\"") && hit.explain().contains("\"send\""), "{}", hit.explain());
        assert!(risky_node(&button("Save")).is_none());
        assert!(risky_node(&Node::new("0", "AXMenuItem").with_title("Delete…")).is_some());
        assert!(risky_node(&Node::new("0", "AXLink").with_title("Buy now")).is_some());
        assert!(risky_node(&Node::new("0", "AXStaticText").with_title("Send us feedback")).is_some(), "unknown roles fail closed");
    }

    #[test]
    fn an_unlabelled_button_is_judged_by_the_text_inside_it() {
        let b = Node::new("0", "AXButton").with_children(vec![Node::new("0.0", "AXGroup").with_children(vec![Node::new("0.0.0", "AXStaticText").with_value("Send")])]);
        assert_eq!(risky_node(&b).unwrap().rule, "send");
        let b = Node::new("0", "AXButton").with_children(vec![Node::new("0.0", "AXImage").with_title("Delete")]);
        assert_eq!(risky_node(&b).unwrap().rule, "delete");
        // too deep to be its label
        let deep = Node::new("0", "AXButton").with_children(vec![Node::new("0.0", "AXGroup").with_children(vec![Node::new("0.0.0", "AXGroup").with_children(vec![Node::new("0.0.0.0", "AXStaticText").with_title("Delete")])])]);
        assert!(risky_node(&deep).is_none());
        // a button that has its own label is not judged by what is inside it
        let b = Node::new("0", "AXButton").with_title("Save").with_children(vec![Node::new("0.0", "AXStaticText").with_value("Delete")]);
        assert!(risky_node(&b).is_none());
    }

    #[test]
    fn menus_that_only_open_and_text_entry_are_never_risky() {
        assert!(risky_node(&Node::new("0", "AXMenuBarItem").with_title("Delete")).is_none());
        let sub = Node::new("0", "AXMenuItem").with_title("Send To").with_children(vec![Node::new("0.0", "AXMenu")]);
        assert!(risky_node(&sub).is_none(), "a submenu only opens");
        assert!(risky_node(&Node::new("0", "AXTextField").with_title("Send a message")).is_none());
        assert!(risky_node(&Node::new("0", "AXTextArea").with_title("Delete").with_value("Delete")).is_none());
        assert!(risky_node(&Node::new("0", "AXWindow").with_title("Send Message")).is_none());
    }

    #[test]
    fn the_label_in_a_refusal_is_cut_and_escaped() {
        let long = format!("Send {}", "x".repeat(200));
        assert_eq!(risky_node(&button(&long)).unwrap().label.chars().count(), 60);
        let e = risky_node(&button("Send\u{202e}\n")).unwrap().explain();
        assert!(!e.contains('\u{202e}') && !e.contains('\n'), "{e:?}");
    }

    #[test]
    fn the_mode_parses_allow_ask_and_deny_and_nothing_else() {
        assert_eq!(RiskyMode::parse("allow"), Some(RiskyMode::Allow));
        assert_eq!(RiskyMode::parse("deny"), Some(RiskyMode::Deny));
        assert_eq!(RiskyMode::parse("ask"), Some(RiskyMode::Ask));
        assert_eq!(RiskyMode::parse("Ask"), None);
        assert_eq!(RiskyMode::parse("Deny"), None);
        assert_eq!(RiskyMode::default(), RiskyMode::Allow);
    }

    // ---- a menu choice, and a click at a point ----

    fn placed(n: Node, x: i32, y: i32, w: i32, h: i32) -> Node { let mut n = n; n.bounds = Some(crate::Bounds::new(x, y, w, h)); n }

    #[test]
    fn a_menu_choice_is_judged_by_its_title() {
        assert_eq!(risky_title("Empty Trash…").unwrap().rule, "empty trash");
        assert_eq!(risky_title("Delete").unwrap().label, "Delete");
        assert!(risky_title("Save As…").is_none() && risky_title("").is_none());
        assert_eq!(risky_title(&format!("Send {}", "x".repeat(200))).unwrap().label.chars().count(), 60);
    }

    #[test]
    fn a_point_is_judged_by_the_smallest_element_there_and_the_controls_around_it() {
        // a Send button whose label is a text child, and a Save button beside it
        let send = placed(Node::new("0.0", "AXButton").with_title("Send"), 10, 10, 80, 30);
        let unlabelled = placed(Node::new("0.1", "AXButton"), 100, 10, 80, 30)
            .with_children(vec![placed(Node::new("0.1.0", "AXStaticText").with_value("Delete"), 110, 15, 40, 20)]);
        let save = placed(Node::new("0.2", "AXButton").with_title("Save"), 200, 10, 80, 30);
        let icon_in_send = placed(Node::new("0.3", "AXButton").with_title("Post"), 300, 10, 80, 30)
            .with_children(vec![placed(Node::new("0.3.0", "AXImage"), 310, 15, 10, 10)]);
        let win = placed(Node::new("0", "AXWindow").with_title("Mail"), 0, 0, 500, 100).with_children(vec![send, unlabelled, save, icon_in_send]);
        let tree = Node::new("", "AXApplication").with_children(vec![win]);
        let rule = |x, y| match risky_at_point(&tree, x, y) { PointRisk::Risky(h) => Some(h.rule), _ => None };
        assert_eq!(rule(20, 20), Some("send"));
        assert_eq!(rule(120, 20), Some("delete"), "the point lands on the text child, which is the label");
        assert_eq!(rule(315, 20), Some("post"), "the point lands on an unlabelled image: the button around it is judged");
        assert_eq!(risky_at_point(&tree, 220, 20), PointRisk::Clear, "Save");
        assert_eq!(risky_at_point(&tree, 450, 90), PointRisk::Clear, "the window's own empty strip");
        assert!(matches!(risky_at_point(&tree, 900, 900), PointRisk::Unplaced(_)), "outside everything: cannot tell, so refused");
        // the window titled "Send Message" is structure, not a press
        let titled = Node::new("", "AXApplication").with_children(vec![placed(Node::new("0", "AXWindow").with_title("Send Message"), 0, 0, 100, 100)]);
        assert_eq!(risky_at_point(&titled, 5, 5), PointRisk::Clear);
    }

    #[test]
    fn a_tree_with_no_positions_cannot_say_what_is_at_a_point() {
        let tree = Node::new("", "AXApplication").with_children(vec![Node::new("0", "AXWindow").with_children(vec![button("Send")])]);
        assert!(matches!(risky_at_point(&tree, 1, 1), PointRisk::Unplaced(_)));
    }

    #[test]
    fn the_point_gate_fails_closed_three_ways() {
        let win = |kids: Vec<Node>| Node::new("", "AXApplication").with_children(vec![placed(Node::new("0", "AXWindow"), 0, 0, 300, 100).with_children(kids)]);
        let b = |title: &str, x| placed(Node::new("0.0", "AXButton").with_title(title), x, 0, 100, 50);
        // 1. one interactive node without a position, whatever else is placed
        let unplaced = win(vec![b("Save", 0), Node::new("0.1", "AXButton").with_title("Mystery")]);
        assert!(matches!(risky_at_point(&unplaced, 10, 10), PointRisk::Unplaced(w) if w.contains("no position")));
        // a node that is not interactive may lack one
        assert_eq!(risky_at_point(&win(vec![b("Save", 0), Node::new("0.1", "AXGroup")]), 10, 10), PointRisk::Clear);
        // 2. a point inside nothing
        assert!(matches!(risky_at_point(&win(vec![b("Save", 0)]), 500, 500), PointRisk::Unplaced(w) if w.contains("inside none")));
        // 3. overlapping siblings: the harmless one is smaller, the risky one is under it
        let over = win(vec![placed(Node::new("0.0", "AXButton").with_title("Save"), 10, 10, 20, 20), placed(Node::new("0.1", "AXButton").with_title("Send"), 0, 0, 100, 50)]);
        assert!(matches!(risky_at_point(&over, 15, 15), PointRisk::Risky(h) if h.rule == "send"));
        assert_eq!(risky_at_point(&over, 80, 40), PointRisk::Risky(RiskyHit { rule: "send", label: "Send".into() }));
    }

    #[test]
    fn the_point_gate_judges_every_element_that_holds_the_point_like_the_id_gate_does() {
        let win = |kids: Vec<Node>| Node::new("", "AXApplication").with_children(vec![placed(Node::new("0", "AXWindow"), 0, 0, 300, 100).with_children(kids)]);
        // a container that is not interactive but whose label says Send holds the point, and so does a harmless button
        let group = placed(Node::new("0.0", "AXGroup").with_title("Send options"), 0, 0, 300, 100)
            .with_children(vec![placed(Node::new("0.0.0", "AXButton").with_title("Save"), 10, 10, 50, 20)]);
        assert!(matches!(risky_at_point(&win(vec![group]), 20, 20), PointRisk::Risky(h) if h.rule == "send"));
        // an element with no position whose label is risky could be under the point, interactive role or not
        let hidden = Node::new("0.1", "AXGroup").with_title("Delete all");
        let tree = win(vec![placed(Node::new("0.0", "AXButton").with_title("Save"), 0, 0, 50, 50), hidden]);
        assert!(matches!(risky_at_point(&tree, 10, 10), PointRisk::Unplaced(w) if w.contains("no position")));
        // one that is harmless in role and label may stay unplaced
        let tree = win(vec![placed(Node::new("0.0", "AXButton").with_title("Save"), 0, 0, 50, 50), Node::new("0.1", "AXStaticText").with_title("Hello")]);
        assert_eq!(risky_at_point(&tree, 10, 10), PointRisk::Clear);
        // an unplaced unlabelled button whose text child is risky is flagged by the text
        let btn = Node::new("0.1", "AXStaticText").with_children(vec![Node::new("0.1.0", "AXStaticText").with_title("Buy now")]);
        let tree = win(vec![placed(Node::new("0.0", "AXButton").with_title("Save"), 0, 0, 50, 50), btn]);
        assert!(matches!(risky_at_point(&tree, 10, 10), PointRisk::Unplaced(_)));
    }
}
