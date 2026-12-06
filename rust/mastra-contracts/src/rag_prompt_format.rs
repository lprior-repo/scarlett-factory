//! Literal port of the pinned Mastra RAG prompt formatter.
//!
//! Reference: `packages/rag/src/document/prompts/format.ts` at
//! `f342fd8c07f68339b254d15efa4ce91028efb116`.
use std::borrow::Cow;

/// Replaces each ASCII `\w+` placeholder with its parameter value, or with
/// an empty string when the parameter is absent. Values are inserted literally.
///
/// `params` models own string-valued record keys only; JavaScript prototype
/// properties (for example `toString`) are outside this typed contract.
pub fn format_prompt<'a>(template: &'a str, params: &[(&str, &str)]) -> Cow<'a, str> {
    let Some((mut start, mut end, mut key)) = find_placeholder(template, 0) else {
        return Cow::Borrowed(template);
    };
    let mut output = String::with_capacity(template.len());
    let mut copied_through = 0;
    loop {
        output.push_str(&template[copied_through..start]);
        let replacement = params
            .iter()
            .find_map(|(name, value)| (*name == key).then_some(*value))
            .map_or("", |value| value);
        output.push_str(replacement);
        copied_through = end;
        let Some(next) = find_placeholder(template, copied_through) else {
            output.push_str(&template[copied_through..]);
            return Cow::Owned(output);
        };
        (start, end, key) = next;
    }
}

/// Finds the next match of JavaScript's default-mode `/{(\w+)}/g`.
fn find_placeholder(template: &str, from: usize) -> Option<(usize, usize, &str)> {
    let bytes = template.as_bytes();
    let mut cursor = from;
    while cursor < bytes.len() {
        if bytes[cursor] != b'{' {
            cursor += 1;
            continue;
        }
        let open = cursor;
        cursor += 1;
        if cursor >= bytes.len() || !is_word_byte(bytes[cursor]) {
            continue;
        }
        let key_start = cursor;
        while cursor < bytes.len() && is_word_byte(bytes[cursor]) {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'}' {
            let key = &template[key_start..cursor];
            return Some((open, cursor + 1, key));
        }
    }
    None
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

#[cfg(test)]
mod tests {
    use super::format_prompt;
    use std::borrow::Cow;

    type Case = (
        &'static str,
        &'static [(&'static str, &'static str)],
        &'static str,
    );

    #[test]
    fn preserves_source_formatter_substitution_contract() {
        let cases: [Case; 10] = [
            (
                "Hello {name}; again {name}.",
                &[("name", "Ada")],
                "Hello Ada; again Ada.",
            ),
            ("A{missing}B{alsoMissing}", &[], "AB"),
            (
                "{token}|{token}",
                &[("token", "$& $1 $` $' \\ {x} [.*] +?")],
                "$& $1 $` $' \\ {x} [.*] +?|$& $1 $` $' \\ {x} [.*] +?",
            ),
            (
                "{a_b}/{ab}/{a-b}/{a.b}/{}/{_}/{0}",
                &[
                    ("a_b", "under"),
                    ("ab", "letters"),
                    ("a-b", "dash"),
                    ("a.b", "dot"),
                    ("_", "under2"),
                    ("0", "zero"),
                ],
                "under/letters/{a-b}/{a.b}/{}/under2/zero",
            ),
            (
                "\\{name\\} {{name}} {name}",
                &[("name", "$name")],
                "\\{name\\} {$name} $name",
            ),
            ("", &[("x", "unused")], ""),
            ("{0}|{empty}|{0}", &[("0", ""), ("empty", "")], "||"),
            (
                "é {name} 名:{名} tail",
                &[("name", "λ雪🧪\nline two"), ("名", "not matched")],
                "é λ雪🧪\nline two 名:{名} tail",
            ),
            (
                "top\n{body}\nbottom",
                &[("body", "α\nβ\n\nend")],
                "top\nα\nβ\n\nend\nbottom",
            ),
            ("{{name}", &[("name", "inside")], "{inside"),
        ];

        cases.iter().for_each(|(template, params, expected)| {
            assert_eq!(format_prompt(template, params), *expected);
        });
    }

    #[test]
    fn returns_borrowed_template_when_no_match_exists() {
        let template = "literal {a-b} {é} {}";
        assert!(matches!(format_prompt(template, &[]), Cow::Borrowed(value) if value == template));
    }

    #[test]
    fn long_open_run_without_word_token_is_borrowed() {
        let template = format!("{}{}", "{".repeat(100_000), "}");
        assert!(matches!(
            format_prompt(&template, &[]),
            Cow::Borrowed(value) if value == template
        ));
    }
}
