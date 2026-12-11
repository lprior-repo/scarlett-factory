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

fn is_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    !matches!(
        c as u32,
        0x00AD
        | 0x061C | 0x180E
        | 0x200B..=0x200F
        | 0x202A..=0x202E
        | 0x2060..=0x206F
        | 0xFEFF
        | 0xFFF9..=0xFFFB
        | 0xE000..=0xF8FF
        | 0xF0000..=0x10FFFD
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
