/// App-level policy. Fails closed: a broken policy blocks everything, a deny
/// entry always wins, and a present allow-list blocks everything not on it.
/// (Site rules and per-session grants arrive with sessions in M2b.)
#[derive(Debug, Clone)]
pub struct Policy {
    rules: Option<Rules>,
}

#[derive(Debug, Clone)]
struct Rules {
    allow: Option<Vec<String>>,
    deny: Vec<String>,
}

impl Policy {
    /// Blocks everything. Use when policy config could not be loaded.
    pub fn broken() -> Self { Self { rules: None } }

    /// Allow every app except those in `deny`.
    pub fn deny(deny: Vec<String>) -> Self { Self::new(None, deny) }

    /// Allow only the apps in `allow`.
    pub fn allow_only(allow: Vec<String>) -> Self { Self::new(Some(allow), vec![]) }

    pub fn new(allow: Option<Vec<String>>, deny: Vec<String>) -> Self {
        Self { rules: Some(Rules { allow, deny }) }
    }

    /// Whether this policy limits anything: a broken one, an allow-list, or a deny entry. With none of those
    /// there is nothing to judge a launch against.
    pub fn restricts(&self) -> bool {
        match &self.rules { None => true, Some(r) => r.allow.is_some() || !r.deny.is_empty() }
    }

    /// Whether this policy has an allow-list (so an explicit permission is possible).
    pub fn has_allow_list(&self) -> bool { self.rules.as_ref().is_some_and(|r| r.allow.is_some()) }

    pub fn allows(&self, app: &str) -> bool { self.allows_names(&[app], &[app]) }

    /// Policy for one app known by several names. A deny is checked against ALL of `deny_against`
    /// (every name the app goes by, so a deny written with its display name also stops access by its
    /// process name). An allow-list is checked against `allow_against` only: the name asked for and the
    /// app's own name, never an outer app's or a helper's, so an allow does not reach further than the
    /// user wrote. Denying is generous and allowing is strict: both fail closed.
    pub fn allows_names(&self, deny_against: &[&str], allow_against: &[&str]) -> bool {
        let Some(r) = &self.rules else { return false };
        // no app is called by a name with a NUL or a line break in it, and C code reads such a name only up to
        // the NUL: it is never a name to let through, whatever the lists say
        if deny_against.iter().chain(allow_against).any(|n| n.chars().any(char::is_control)) { return false; }
        // A deny also catches the spellings the system itself accepts for the same app: `open -a textedit`
        // and `TextEdit.app` both start TextEdit. An allow stays exact (allowing is strict).
        if deny_against.iter().any(|n| r.deny.iter().any(|a| folded(a) == folded(n))) {
            return false;
        }
        match &r.allow {
            None => true,
            Some(list) => allow_against.iter().any(|n| list.iter().any(|a| a == n)),
        }
    }
}

/// A name as the system might compare app names when it launches or looks one up, and then some:
/// the directory and a trailing `.app` or `.exe` dropped, case ignored, accents and combining marks
/// ignored (a decomposed `Cafe` + accent and a precomposed `Café` are one file name to the file
/// system), full-width letters made plain, and characters that print as nothing removed. Folding is
/// deliberately generous: it is used to catch a name on the deny list, where matching too much only
/// blocks too much. The backends compare names exactly, so a spelling that folds to a denied name but
/// is not that exact name reaches no app; the folding is what keeps a looser launcher from being a way
/// round the list.
pub(crate) fn folded(name: &str) -> String {
    let n = name.trim().trim_end_matches(['/', '\\']);
    let n = n.rsplit(['/', '\\']).next().unwrap_or(n).trim();
    let n = ["app", "exe"].iter().find_map(|ext| {
        let cut = n.len().checked_sub(ext.len() + 1)?;
        (cut > 0 && n.is_char_boundary(cut) && n[cut..].starts_with('.') && n[cut + 1..].eq_ignore_ascii_case(ext)).then(|| &n[..cut])
    }).unwrap_or(n);
    let mut out = String::with_capacity(n.len());
    for c in n.chars() {
        let c = match c {
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c), // full-width ASCII
            c => c,
        };
        let c = ACCENTED.chars().position(|a| a == c).and_then(|i| PLAIN.chars().nth(i)).unwrap_or(c);
        if disappears(c) { continue; }
        out.extend(c.to_lowercase().filter(|l| !disappears(*l)));
    }
    out
}

/// Combining marks, controls and format characters (zero-width, bidi, joiners, tags, variation selectors).
fn disappears(c: char) -> bool {
    c.is_control() || matches!(c as u32,
        0x300..=0x36f | 0xad | 0x61c | 0x115f | 0x1160 | 0x180b..=0x180e | 0x200b..=0x200f | 0x202a..=0x202e
        | 0x2060..=0x2064 | 0x2066..=0x206f | 0x3164 | 0xfe00..=0xfe0f | 0xfeff | 0xffa0 | 0xe0000..=0xe0fff)
}

/// Latin letters with an accent (Latin-1, Latin Extended-A and -B, Latin Extended Additional) and the
/// plain letter each is made of: the two strings line up by position.
const ACCENTED: &str = "ÀÁÂÃÄÅÇÈÉÊËÌÍÎÏÑÒÓÔÕÖÙÚÛÜÝàáâãäåçèéêëìíîïñòóôõöùúûüýÿĀāĂăĄąĆćĈĉĊċČčĎďĒēĔĕĖėĘęĚěĜĝĞğĠġĢģĤĥĨĩĪīĬĭĮįİĴĵĶķĹĺĻļĽľŃńŅņŇňŌōŎŏŐőŔŕŖŗŘřŚśŜŝŞşŠšŢţŤťŨũŪūŬŭŮůŰűŲųŴŵŶŷŸŹźŻżŽžƠơƯưǍǎǏǐǑǒǓǔǕǖǗǘǙǚǛǜǞǟǠǡǦǧǨǩǪǫǬǭǰǴǵǸǹǺǻȀȁȂȃȄȅȆȇȈȉȊȋȌȍȎȏȐȑȒȓȔȕȖȗȘșȚțȞȟȦȧȨȩȪȫȬȭȮȯȰȱȲȳḀḁḂḃḄḅḆḇḈḉḊḋḌḍḎḏḐḑḒḓḔḕḖḗḘḙḚḛḜḝḞḟḠḡḢḣḤḥḦḧḨḩḪḫḬḭḮḯḰḱḲḳḴḵḶḷḸḹḺḻḼḽḾḿṀṁṂṃṄṅṆṇṈṉṊṋṌṍṎṏṐṑṒṓṔṕṖṗṘṙṚṛṜṝṞṟṠṡṢṣṤṥṦṧṨṩṪṫṬṭṮṯṰṱṲṳṴṵṶṷṸṹṺṻṼṽṾṿẀẁẂẃẄẅẆẇẈẉẊẋẌẍẎẏẐẑẒẓẔẕẖẗẘẙẠạẢảẤấẦầẨẩẪẫẬậẮắẰằẲẳẴẵẶặẸẹẺẻẼẽẾếỀềỂểỄễỆệỈỉỊịỌọỎỏỐốỒồỔổỖỗỘộỚớỜờỞởỠỡỢợỤụỦủỨứỪừỬửỮữỰựỲỳỴỵỶỷỸỹ";
const PLAIN: &str = "AAAAAACEEEEIIIINOOOOOUUUUYaaaaaaceeeeiiiinooooouuuuyyAaAaAaCcCcCcCcDdEeEeEeEeEeGgGgGgGgHhIiIiIiIiIJjKkLlLlLlNnNnNnOoOoOoRrRrRrSsSsSsSsTtTtUuUuUuUuUuUuWwYyYZzZzZzOoUuAaIiOoUuUuUuUuUuAaAaGgKkOoOojGgNnAaAaAaEeEeIiIiOoOoRrRrUuUuSsTtHhAaEeOoOoOoOoYyAaBbBbBbCcDdDdDdDdDdEeEeEeEeEeFfGgHhHhHhHhHhIiIiKkKkKkLlLlLlLlMmMmMmNnNnNnNnOoOoOoOoPpPpRrRrRrRrSsSsSsSsSsTtTtTtTtUuUuUuUuUuVvVvWwWwWwWwWwXxXxYyZzZzZzhtwyAaAaAaAaAaAaAaAaAaAaAaAaEeEeEeEeEeEeEeEeIiIiOoOoOoOoOoOoOoOoOoOoOoOoUuUuUuUuUuUuUuYyYyYyYy";

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> { v.iter().map(|x| x.to_string()).collect() }

    #[test]
    fn only_a_policy_with_something_in_it_restricts() {
        assert!(Policy::allow_only(vec![]).has_allow_list() && !Policy::deny(vec!["M".into()]).has_allow_list() && !Policy::broken().has_allow_list());
        assert!(!Policy::deny(vec![]).restricts());
        assert!(Policy::deny(vec!["Mail".into()]).restricts());
        assert!(Policy::allow_only(vec![]).restricts(), "an empty allow-list allows nothing");
        assert!(Policy::allow_only(vec!["A".into()]).restricts());
        assert!(Policy::broken().restricts());
    }

    #[test]
    fn broken_policy_blocks_all() {
        assert!(!Policy::broken().allows("Notes"));
    }

    #[test]
    fn deny_list_blocks_only_listed() {
        let p = Policy::deny(s(&["Mail"]));
        assert!(!p.allows("Mail") && p.allows("Notes"));
    }

    #[test]
    fn allow_list_blocks_everything_else() {
        let p = Policy::allow_only(s(&["TextEdit"]));
        assert!(p.allows("TextEdit") && !p.allows("Mail"));
    }

    #[test]
    fn a_deny_catches_other_spellings_of_the_same_app_but_an_allow_stays_exact() {
        let d = Policy::deny(s(&["TextEdit"]));
        for name in ["textedit", "TEXTEDIT", "TextEdit.app", "textedit.APP", " TextEdit "] {
            assert!(!d.allows(name), "{name:?}");
        }
        assert!(d.allows("TextEdit2") && d.allows("Edit") && d.allows(".app"));
        let a = Policy::allow_only(s(&["TextEdit"]));
        assert!(a.allows("TextEdit") && !a.allows("textedit") && !a.allows("TextEdit.app"), "allowing is strict");
        assert!(!Policy::deny(s(&["Mail.app"])).allows("mail"), "a deny written with .app also covers the plain name");
    }

    #[test]
    fn deny_beats_allow() {
        let p = Policy::new(Some(s(&["Mail", "Notes"])), s(&["Mail"]));
        assert!(!p.allows("Mail") && p.allows("Notes"));
    }

    #[test]
    fn a_deny_on_any_name_wins_and_an_allow_only_reaches_the_name_asked_and_the_apps_own() {
        let p = Policy::deny(s(&["Microsoft Teams"]));
        assert!(!p.allows_names(&["MSTeams", "Microsoft Teams"], &["MSTeams", "Microsoft Teams"]), "denied by display name, reached by process name");
        assert!(p.allows_names(&["Notes"], &["Notes"]));
        let a = Policy::allow_only(s(&["Zen"]));
        assert!(a.allows_names(&["zen", "Zen"], &["zen", "Zen"]), "allowed by its own bundle name");
        assert!(!a.allows_names(&["zen"], &["zen"]));
        // an outer app's name is a deny alias but not an allow: a helper inside Zen.app is not Zen
        assert!(!a.allows_names(&["Zen Helper", "Zen", "Zen Helper"], &["Zen Helper", "Zen Helper"]));
        assert!(!Policy::broken().allows_names(&["x"], &["x"]));
        let both = Policy::new(Some(s(&["Zen"])), s(&["zen"]));
        assert!(!both.allows_names(&["zen", "Zen"], &["zen", "Zen"]), "deny beats allow across names");
    }

    #[test]
    fn empty_allow_list_blocks_all() {
        assert!(!Policy::allow_only(vec![]).allows("Notes"));
    }
}
