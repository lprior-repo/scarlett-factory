//! Python-compatible `repr` of strings and lists, so report text matches the original scripts.
//!
//! Follows CPython's `unicode_repr`: a string containing `'` but no `"` is quoted with `"`;
//! otherwise `'` is used and escaped. Backslash, the chosen quote, `\t`, `\n`, `\r` and
//! non-printable characters are escaped as `\\`, `\'`/`\"`, `\t`, `\n`, `\r`, `\xhh`, `\uhhhh`
//! or `\Uhhhhhhhh`.
//!
//! Printability is approximated without the full Unicode general-category table: C0/C1 controls,
//! non-space whitespace (Zs/Zl/Zp), common format characters (Cf), and private-use planes
//! (Co) are escaped. Unassigned code points (Cn) are not detected and are emitted verbatim.

/// Python `repr(str)` for one string.
pub fn str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if is_printable(c) => out.push(c),
            c => push_escape(&mut out, c),
        }
    }
    out.push(quote);
    out
}

/// Python list-of-str repr: `['a', 'b']`.
pub fn list_repr(items: &[String]) -> String {
    let parts: Vec<String> = items.iter().map(|i| str_repr(i)).collect();
    format!("[{}]", parts.join(", "))
}

fn push_escape(out: &mut String, c: char) {
    let code = c as u32;
    if code <= 0xff {
        out.push_str(&format!("\\x{code:02x}"));
    } else if code <= 0xffff {
        out.push_str(&format!("\\u{code:04x}"));
    } else {
        out.push_str(&format!("\\U{code:08x}"));
    }
}

/// Approximation of CPython's `str.isprintable` per character (space is printable).
fn is_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    !matches!(
        c as u32,
        0x00AD                  // soft hyphen (Cf)
        | 0x061C | 0x180E       // Arabic letter mark, Mongolian vowel separator (Cf)
        | 0x200B..=0x200F       // zero-width space, joiners, LRM/RLM (Cf)
        | 0x202A..=0x202E       // bidi embeddings and overrides (Cf)
        | 0x2060..=0x206F       // word joiner, invisible operators (Cf)
        | 0xFEFF                // BOM / zero-width no-break space (Cf)
        | 0xFFF9..=0xFFFB       // interlinear annotation marks (Cf)
        | 0xE000..=0xF8FF       // private use (Co)
        | 0xF0000..=0x10FFFD // supplementary private use (Co)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_repr_matches_python_quoting() {
        assert_eq!(list_repr(&[]), "[]");
        assert_eq!(list_repr(&["a".into(), "b".into()]), "['a', 'b']");
    }

    #[test]
    fn apostrophe_switches_to_double_quotes() {
        assert_eq!(str_repr("Hero's Albedo"), "\"Hero's Albedo\"");
        assert_eq!(list_repr(&["Hero's Albedo".into()]), "[\"Hero's Albedo\"]");
    }

    #[test]
    fn double_quote_alone_keeps_single_quotes() {
        assert_eq!(str_repr("say \"hi\""), "'say \"hi\"'");
    }

    #[test]
    fn both_quote_kinds_escape_the_single_quote_delimiter() {
        assert_eq!(str_repr("It's \"x\""), "'It\\'s \"x\"'");
    }

    #[test]
    fn backslash_and_whitespace_are_escaped() {
        assert_eq!(str_repr("a\\b"), "'a\\\\b'");
        assert_eq!(str_repr("a\tb\nc\rd"), "'a\\tb\\nc\\rd'");
    }

    #[test]
    fn controls_and_non_printables_use_hex_escapes() {
        assert_eq!(str_repr("\u{1}"), "'\\x01'");
        assert_eq!(str_repr("\u{7f}"), "'\\x7f'");
        assert_eq!(str_repr("\u{a0}"), "'\\xa0'");
        assert_eq!(str_repr("\u{200b}"), "'\\u200b'");
        assert_eq!(str_repr("\u{e000}"), "'\\ue000'");
        assert_eq!(str_repr("\u{f0001}"), "'\\U000f0001'");
    }

    #[test]
    fn printable_unicode_is_kept_verbatim() {
        assert_eq!(str_repr("café 🙂"), "'café 🙂'");
        assert_eq!(str_repr(""), "''");
    }
}
