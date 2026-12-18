//! Text that came from a recipe file or a file name, made safe to print.
//!
//! A terminal obeys escape sequences, and bidirectional and zero-width format characters can make one line read as
//! another. Everything a recipe controls (its name, description, parameter descriptions, choices, a step's values,
//! the file's name and its path, a parse error that quotes a line of it) is passed through here before it is printed.

/// Whether `c` is a control character (including ESC, DEL and the C1 range) or an invisible format character that
/// can hide or reorder text: soft hyphen, Arabic format marks, zero-width characters, the line and paragraph
/// separators, bidirectional marks, embeddings, isolates and overrides, the BOM, interlinear annotation, language
/// tags and a few more (Unicode general categories Cc and Cf, plus U+2028 and U+2029).
pub fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c as u32,
            0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x8E2 | 0x180E | 0x200B..=0x200F | 0x2028..=0x202E
                | 0x2060..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F
                | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F
        )
}

/// Whether a string has none of those: what the loader requires of anything it will print later.
pub fn is_plain(s: &str) -> bool {
    !s.chars().any(is_hidden)
}

fn escape(s: &str, keep_newline: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if is_hidden(c) && !(keep_newline && c == '\n') {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

/// One line: every control or invisible character, a newline included, becomes `\u{..}`. Other text, accents,
/// scripts and emoji, is unchanged.
pub fn safe_inline(s: &str) -> String {
    escape(s, false)
}

/// Several lines: the same, but a newline stays a newline.
pub fn safe_block(s: &str) -> String {
    escape(s, true)
}
