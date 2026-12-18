//! `{{name}}` placeholders in one string.

/// A piece of a template: text to keep, or a parameter to put in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Lit(String),
    Param(String),
}

/// Whether `s` is a name a parameter can have: a lowercase letter, then up to 31 lowercase letters, digits or `_`.
pub fn valid_param_name(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some('a'..='z'))
        && s.len() <= 32
        && c.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
}

/// Split a template into literal text and placeholders. `{{ name }}` may have spaces inside. A `{{` that does not
/// close, a `}}` that does not belong to a placeholder, and anything between the braces that is not a parameter
/// name are errors: there is no escape, so a stray brace pair is a typo and never silently text.
pub fn parse(s: &str) -> Result<Vec<Piece>, String> {
    let mut out = vec![];
    let mut rest = s;
    while !rest.is_empty() {
        let (open, close) = (rest.find("{{"), rest.find("}}"));
        if close.is_some_and(|c| open.is_none_or(|o| c < o)) {
            return Err("a `}}` with no `{{` before it".into());
        }
        let Some(o) = open else {
            out.push(Piece::Lit(rest.to_string()));
            break;
        };
        if o > 0 {
            out.push(Piece::Lit(rest[..o].to_string()));
        }
        let after = &rest[o + 2..];
        let end = after
            .find("}}")
            .ok_or("a `{{` that is never closed with `}}`")?;
        let inner = &after[..end];
        if inner.contains("{{") {
            return Err("a `{{` inside a placeholder".into());
        }
        if !valid_param_name(inner.trim()) {
            return Err(format!("`{{{{{inner}}}}}` is not a parameter name (a lowercase letter, then lowercase letters, digits or `_`)"));
        }
        out.push(Piece::Param(inner.trim().to_string()));
        rest = &after[end + 2..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_text_and_placeholders() {
        assert_eq!(
            parse("a {{x}} b{{ y }}").unwrap(),
            [
                Piece::Lit("a ".into()),
                Piece::Param("x".into()),
                Piece::Lit(" b".into()),
                Piece::Param("y".into())
            ]
        );
        assert_eq!(parse("plain").unwrap(), [Piece::Lit("plain".into())]);
        assert_eq!(parse("").unwrap(), []);
    }

    #[test]
    fn stray_or_malformed_braces_are_errors() {
        for bad in [
            "{{",
            "x {{y",
            "}}",
            "x }} y {{z}}",
            "{{}}",
            "{{ }}",
            "{{a b}}",
            "{{A}}",
            "{{1a}}",
            "{{{{a}}}}",
            "{{a}}}}",
            "{{a-b}}",
            "{{a.b}}",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_message_shows_what_was_written() {
        assert!(parse("{{te xt}}").unwrap_err().contains("te xt"));
    }
}
