use crate::limits::MAX_WORKFLOW_BYTES;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn rewrite(
    value: &str,
    outputs: &BTreeMap<String, String>,
) -> Result<String, &'static str> {
    resolve(value, outputs).map(|(text, _)| text)
}

struct Expansion<'a> {
    text: String,
    producers: BTreeSet<&'a str>,
}

struct Lex {
    quote: Option<char>,
    escaped: bool,
    consumed: u32,
    previous: Option<char>,
}

pub(super) fn resolve<'a>(
    value: &str,
    outputs: &'a BTreeMap<String, String>,
) -> Result<(String, BTreeSet<&'a str>), &'static str> {
    if value.len() > MAX_WORKFLOW_BYTES {
        return Err("expression exceeds byte limit");
    }
    let mut expansion = Expansion {
        text: String::new(),
        producers: BTreeSet::new(),
    };
    let mut lex = Lex {
        quote: None,
        escaped: false,
        consumed: 0,
        previous: None,
    };
    for (offset, character) in value.char_indices() {
        let position = u32::try_from(offset).map_err(|_| "expression exceeds byte limit")?;
        if position < lex.consumed {
            continue;
        }
        if literal(&mut lex, character) {
            append(&mut expansion.text, character.encode_utf8(&mut [0; 4]))?;
            continue;
        }
        if character == '$' {
            reference(value, offset, outputs, &mut lex, &mut expansion)?;
        } else {
            append(&mut expansion.text, character.encode_utf8(&mut [0; 4]))?;
            lex.previous = Some(character);
        }
    }
    if lex.quote.is_some() || lex.escaped {
        return Err("unterminated literal or escape");
    }
    Ok((expansion.text, expansion.producers))
}

fn literal(lex: &mut Lex, character: char) -> bool {
    if lex.escaped {
        lex.escaped = false;
        lex.previous = Some(character);
        return true;
    }
    if character == '\\' {
        lex.escaped = true;
        return true;
    }
    if let Some(quote) = lex.quote {
        if character == quote {
            lex.quote = None;
        }
        lex.previous = Some(character);
        return true;
    }
    if matches!(character, '\'' | '"') {
        lex.quote = Some(character);
        lex.previous = Some(character);
        return true;
    }
    false
}

fn reference<'a>(
    value: &str,
    offset: usize,
    outputs: &'a BTreeMap<String, String>,
    lex: &mut Lex,
    expansion: &mut Expansion<'a>,
) -> Result<(), &'static str> {
    if lex
        .previous
        .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$'))
    {
        return Err("unsupported reference boundary");
    }
    let start = offset
        .checked_add(1)
        .ok_or("expression exceeds byte limit")?;
    let remaining = value.get(start..).ok_or("invalid reference")?;
    let length = remaining
        .bytes()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.'))
        .count();
    let alias = remaining.get(..length).ok_or("invalid reference")?;
    let suffix = remaining.get(length..).ok_or("invalid reference")?;
    if suffix.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return Err("unsupported reference boundary");
    }
    if alias.is_empty() || !alias.split('.').all(super::identifier) {
        return Err("unsupported reference");
    }
    if let Some(field) = alias.strip_prefix("input.") {
        append(&mut expansion.text, "input.")?;
        append(&mut expansion.text, field)?;
    } else {
        let key = match alias.strip_prefix("step.") {
            Some(key) => key,
            None => alias,
        };
        if !super::identifier(key) || key == "input" {
            return Err("unsupported reference");
        }
        let producer = outputs.get(key).ok_or("unknown output reference")?;
        if !super::identifier(producer) {
            return Err("invalid output producer");
        }
        append(&mut expansion.text, "nodes.")?;
        append(&mut expansion.text, producer)?;
        append(&mut expansion.text, ".output")?;
        expansion.producers.insert(producer.as_str());
    }
    let consumed = start
        .checked_add(length)
        .ok_or("expression exceeds byte limit")?;
    lex.consumed = u32::try_from(consumed).map_err(|_| "expression exceeds byte limit")?;
    lex.previous = alias.chars().next_back();
    Ok(())
}

fn append(text: &mut String, part: &str) -> Result<(), &'static str> {
    let length = text
        .len()
        .checked_add(part.len())
        .ok_or("expression exceeds byte limit")?;
    if length > MAX_WORKFLOW_BYTES {
        return Err("expression exceeds byte limit");
    }
    text.try_reserve(part.len())
        .map_err(|_| "expression allocation failed")?;
    text.push_str(part);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{resolve, rewrite};
    use crate::limits::MAX_WORKFLOW_BYTES;
    use std::collections::{BTreeMap, BTreeSet};

    fn outputs() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("answer".into(), "compute".into()),
            ("other".into(), "fetch".into()),
        ])
    }

    #[test]
    fn rewrites_aliases_and_input_fields() {
        assert_eq!(
            rewrite("$answer + $step.answer + $input.count", &outputs()),
            Ok("nodes.compute.output + nodes.compute.output + input.count".into())
        );
        assert_eq!(
            resolve("$answer + $step.answer + $other + $input.count", &outputs()),
            Ok((
                "nodes.compute.output + nodes.compute.output + nodes.fetch.output + input.count"
                    .into(),
                BTreeSet::from(["compute", "fetch"])
            ))
        );
    }

    #[test]
    fn preserves_quotes_escapes_and_unicode() {
        let value = r#"['$missing', "escaped \" $other", \$missing, 'λ'] + $answer"#;
        assert_eq!(
            rewrite(value, &outputs()),
            Ok(
                r#"['$missing', "escaped \" $other", \$missing, 'λ'] + nodes.compute.output"#
                    .into()
            )
        );
        assert_eq!(
            resolve(value, &outputs()).map(|(_, producers)| producers),
            Ok(BTreeSet::from(["compute"]))
        );
    }

    #[test]
    fn rejects_unknown_and_unsupported_references() {
        for value in [
            "$missing",
            "$input",
            "$input..field",
            "$answer.",
            "${{ $answer }}",
            "$$answer",
            "word$answer",
            "$9",
            "$compute.other",
            "'$answer",
            "\\",
        ] {
            assert!(rewrite(value, &outputs()).is_err(), "{value}");
            assert!(resolve(value, &outputs()).is_err(), "{value}");
        }
    }

    #[test]
    fn bounds_source_and_expansion_bytes() {
        let exact = " ".repeat(MAX_WORKFLOW_BYTES);
        assert_eq!(rewrite(&exact, &outputs()), Ok(exact.to_owned()));
        assert!(rewrite(&format!("{exact} "), &outputs()).is_err());
        let expanding = format!("{}$answer", " ".repeat(MAX_WORKFLOW_BYTES - 7));
        assert!(rewrite(&expanding, &outputs()).is_err());
        assert_eq!(rewrite("", &outputs()), Ok(String::new()));
        assert_eq!(
            resolve("42", &outputs()),
            Ok(("42".into(), BTreeSet::new()))
        );
    }
}
