use std::env;
use std::fs;
use std::process::{self, Command};

// Small source scanner for this constrained production contract: recognizes ordinary public
// functions, nested comments, escaped/raw strings, and balanced parameter/body delimiters.
// It intentionally rejects generics, where-clauses, attributes between visibility and fn,
// and complex declarative macros rather than guessing at source identity.
const SYMBOLS: [(&str, &str, &str); 4] = [
    (
        "eligible",
        "pubfneligible(remaining:u32,cost:u32,available:u32)->bool",
        "result == (remaining == 0 && cost > 0 && cost <= available)",
    ),
    (
        "current",
        "pubfncurrent(expected:u64,supplied:u64)->bool",
        "result == (expected > 0 && expected == supplied)",
    ),
    (
        "publish",
        "pubfnpublish(expected:u64,supplied:u64,verified:bool,same_tree:bool)->bool",
        "result == (expected > 0 && expected == supplied && verified && same_tree)",
    ),
    (
        "next_generation",
        "pubfnnext_generation(previous:u64)->Option<u64>",
        "match result { Some(next) => previous < u64::MAX && next == previous + 1, None => previous == u64::MAX }",
    ),
];

#[derive(Debug)]
struct Extracted<'a> {
    name: &'a str,
    parameters: &'a str,
    signature: String,
    body: &'a str,
    line: usize,
}

fn ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn skip_quoted(source: &str, start: usize, quote: u8) -> Result<usize, String> {
    let bytes = source.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i = (i + 2).min(bytes.len()),
            byte if byte == quote => return Ok(i + 1),
            _ => i += 1,
        }
    }
    Err("unterminated Rust string/character literal".into())
}

fn skip_raw_string(source: &str, start: usize) -> Result<Option<usize>, String> {
    let bytes = source.as_bytes();
    let mut i = if bytes.get(start..start + 2) == Some(b"br") {
        start + 2
    } else if bytes.get(start) == Some(&b'r') {
        start + 1
    } else {
        return Ok(None);
    };
    while bytes.get(i) == Some(&b'#') {
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return Ok(None);
    }
    let hashes = i
        - start
        - if bytes.get(start..start + 2) == Some(b"br") {
            2
        } else {
            1
        };
    let closing = format!("\"{}", "#".repeat(hashes));
    let end = source[i + 1..]
        .find(&closing)
        .ok_or_else(|| "unterminated Rust raw string literal".to_string())?;
    Ok(Some(i + 1 + end + closing.len()))
}

fn skip_comment_or_literal(source: &str, i: usize) -> Result<Option<usize>, String> {
    let bytes = source.as_bytes();
    if bytes.get(i..i + 2) == Some(b"//") {
        return Ok(Some(
            source[i + 2..]
                .find('\n')
                .map_or(source.len(), |n| i + 3 + n),
        ));
    }
    if bytes.get(i..i + 2) == Some(b"/*") {
        let mut depth = 1usize;
        let mut j = i + 2;
        while j < bytes.len() && depth != 0 {
            if bytes.get(j..j + 2) == Some(b"/*") {
                depth += 1;
                j += 2;
            } else if bytes.get(j..j + 2) == Some(b"*/") {
                depth -= 1;
                j += 2;
            } else {
                j += 1;
            }
        }
        return if depth == 0 {
            Ok(Some(j))
        } else {
            Err("unterminated Rust block comment".into())
        };
    }
    if let Some(end) = skip_raw_string(source, i)? {
        return Ok(Some(end));
    }
    if bytes.get(i..i + 2) == Some(b"b\"") {
        return skip_quoted(source, i + 1, b'"').map(Some);
    }
    match bytes.get(i) {
        Some(b'"') => return skip_quoted(source, i, b'"').map(Some),
        Some(b'\'') => {
            // A lifetime is a quote followed by an identifier with no closing quote.
            let mut j = i + 1;
            if bytes.get(j) == Some(&b'\\') {
                return skip_quoted(source, i, b'\'').map(Some);
            }
            if bytes.get(j).is_some_and(|b| ident_start(*b)) {
                j += 1;
                while bytes.get(j).is_some_and(|b| ident_continue(*b)) {
                    j += 1;
                }
                if bytes.get(j) != Some(&b'\'') {
                    return Ok(None);
                }
            }
            return skip_quoted(source, i, b'\'').map(Some);
        }
        _ => {}
    }
    Ok(None)
}

fn skip_space_and_comments(source: &str, mut i: usize) -> Result<usize, String> {
    let bytes = source.as_bytes();
    loop {
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        match skip_comment_or_literal(source, i)? {
            Some(end)
                if bytes.get(i..i + 2) == Some(b"//") || bytes.get(i..i + 2) == Some(b"/*") =>
            {
                i = end
            }
            _ => return Ok(i),
        }
    }
}

fn token_is(source: &str, i: usize, token: &str) -> bool {
    source.as_bytes().get(i..i + token.len()) == Some(token.as_bytes())
        && source
            .as_bytes()
            .get(i + token.len())
            .is_none_or(|byte| !ident_continue(*byte))
}

fn find_functions<'a>(source: &'a str) -> Result<Vec<Extracted<'a>>, String> {
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(end) = skip_comment_or_literal(source, i)? {
            // Apostrophe lifetimes return None; other literals/comments are skipped.
            if end > i
                && (bytes.get(i..i + 2) == Some(b"//")
                    || bytes.get(i..i + 2) == Some(b"/*")
                    || bytes.get(i) == Some(&b'"')
                    || bytes.get(i..i + 2) == Some(b"b\"")
                    || bytes.get(i..i + 1) == Some(b"r"))
            {
                i = end;
                continue;
            }
        }
        if !bytes.get(i).is_some_and(|b| ident_start(*b)) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while bytes.get(i).is_some_and(|b| ident_continue(*b)) {
            i += 1;
        }
        if &source[start..i] != "pub" {
            continue;
        }
        let fn_start = skip_space_and_comments(source, i)?;
        if !token_is(source, fn_start, "fn") {
            continue;
        }
        let name_start = skip_space_and_comments(source, fn_start + 2)?;
        if !bytes.get(name_start).is_some_and(|b| ident_start(*b)) {
            continue;
        }
        let mut name_end = name_start + 1;
        while bytes.get(name_end).is_some_and(|b| ident_continue(*b)) {
            name_end += 1;
        }
        let name = &source[name_start..name_end];
        if !SYMBOLS.iter().any(|(target, _, _)| *target == name) {
            continue;
        }
        let args_open = skip_space_and_comments(source, name_end)?;
        if bytes.get(args_open) != Some(&b'(') {
            continue;
        }
        let mut depth = 0usize;
        let mut cursor = args_open;
        let args_end = loop {
            if cursor >= bytes.len() {
                return Err(format!("unterminated parameter list for {name}"));
            }
            if let Some(end) = skip_comment_or_literal(source, cursor)? {
                if end > cursor
                    && (bytes.get(cursor..cursor + 2) == Some(b"//")
                        || bytes.get(cursor..cursor + 2) == Some(b"/*")
                        || bytes.get(cursor) == Some(&b'\"'))
                {
                    cursor = end;
                    continue;
                }
            }
            match bytes[cursor] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break cursor + 1;
                    }
                }
                _ => {}
            }
            cursor += 1;
        };
        let arrow = skip_space_and_comments(source, args_end)?;
        if bytes.get(arrow..arrow + 2) != Some(b"->") {
            return Err(format!("missing return type for production guard {name}"));
        }
        let mut body_open = arrow + 2;
        loop {
            if body_open >= bytes.len() {
                return Err(format!("missing body for production guard {name}"));
            }
            if let Some(end) = skip_comment_or_literal(source, body_open)? {
                if end > body_open
                    && (bytes.get(body_open..body_open + 2) == Some(b"//")
                        || bytes.get(body_open..body_open + 2) == Some(b"/*")
                        || bytes.get(body_open) == Some(&b'\"'))
                {
                    body_open = end;
                    continue;
                }
            }
            if bytes[body_open] == b'{' {
                break;
            }
            body_open += 1;
        }
        let (symbol, expected_signature, _) = SYMBOLS
            .iter()
            .find(|(target, _, _)| *target == name)
            .expect("filtered above");
        let parameters = &source[args_open + 1..args_end - 1];
        let raw_signature = &source[start..body_open];
        let signature: String = raw_signature
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if signature != *expected_signature {
            return Err(format!(
                "unexpected production signature for {name}: {signature}"
            ));
        }
        let mut depth = 0usize;
        let mut cursor = body_open;
        let body_end = loop {
            if cursor >= bytes.len() {
                return Err(format!("unterminated body for production guard {name}"));
            }
            if let Some(end) = skip_comment_or_literal(source, cursor)? {
                if end > cursor
                    && (bytes.get(cursor..cursor + 2) == Some(b"//")
                        || bytes.get(cursor..cursor + 2) == Some(b"/*")
                        || bytes.get(cursor) == Some(&b'\"'))
                {
                    cursor = end;
                    continue;
                }
            }
            match bytes[cursor] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        break cursor + 1;
                    }
                }
                _ => {}
            }
            cursor += 1;
        };
        let line = source[..start]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count()
            + 1;
        found.push(Extracted {
            name: symbol,
            parameters,
            signature,
            body: &source[body_open..body_end],
            line,
        });
        i = body_end;
    }
    for (name, _, _) in SYMBOLS {
        if found.iter().filter(|item| item.name == name).count() != 1 {
            return Err(format!(
                "expected exactly one public production definition of {name}"
            ));
        }
    }
    let mut source_order: Vec<usize> = SYMBOLS
        .iter()
        .map(|(name, _, _)| found.iter().find(|item| item.name == *name).unwrap().line)
        .collect();
    source_order.sort_unstable();
    if source_order != found.iter().map(|item| item.line).collect::<Vec<_>>() {
        return Err("production guard definitions are not in the expected source order".into());
    }
    Ok(found)
}

fn sha256(input: &[u8]) -> Result<String, Box<dyn std::error::Error>> {
    use std::io::Write;

    let mut child = Command::new("sha256sum")
        .stdin(process::Stdio::piped())
        .stdout(process::Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("missing sha256sum stdin")?
        .write_all(input)?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err("sha256sum failed".into());
    }
    let line = String::from_utf8(output.stdout)?;
    Ok(line
        .split_whitespace()
        .next()
        .ok_or("sha256sum emitted no hash")?
        .to_owned())
}

#[cfg(test)]
mod tests {
    use super::{SYMBOLS, find_functions, sha256};

    #[test]
    fn extracts_all_public_contract_functions_without_entering_comments_or_literals() {
        let source = r##"
            // pub fn eligible(remaining: u32, cost: u32, available: u32) -> bool { panic!("shadow") }
            const TEXT: &str = r#"pub fn current(expected: u64, supplied: u64) -> bool { false }"#;
            pub fn eligible(remaining: u32, cost: u32, available: u32) -> bool { remaining == 0 && cost > 0 && cost <= available }
            pub fn current(expected: u64, supplied: u64) -> bool { expected > 0 && expected == supplied }
            pub fn publish(expected: u64, supplied: u64, verified: bool, same_tree: bool) -> bool { current(expected, supplied) && verified && same_tree }
            pub fn next_generation(previous: u64) -> Option<u64> { previous.checked_add(1) }
        "##;
        let extracted = find_functions(source).unwrap();
        assert_eq!(extracted.len(), SYMBOLS.len());
        assert_eq!(extracted[0].name, "eligible");
        assert!(extracted[0].body.contains("cost <= available"));
    }

    #[test]
    fn rejects_duplicate_public_definitions() {
        let source = r#"
            pub fn eligible(remaining: u32, cost: u32, available: u32) -> bool { remaining == 0 && cost > 0 && cost <= available }
            pub fn eligible(remaining: u32, cost: u32, available: u32) -> bool { remaining == 0 && cost > 0 && cost <= available }
            pub fn current(expected: u64, supplied: u64) -> bool { expected > 0 && expected == supplied }
            pub fn publish(expected: u64, supplied: u64, verified: bool, same_tree: bool) -> bool { current(expected, supplied) && verified && same_tree }
            pub fn next_generation(previous: u64) -> Option<u64> { previous.checked_add(1) }
        "#;
        assert!(
            find_functions(source)
                .unwrap_err()
                .contains("expected exactly one public production definition of eligible")
        );
    }

    #[test]
    fn rejects_changed_production_signatures() {
        let source = r#"
            pub fn eligible(remaining: u32, cost: u32, available: u32) -> bool { false }
            pub fn current(expected: u64, supplied: u64) -> bool { expected > 0 && expected == supplied }
            pub fn publish(expected: u64, supplied: u64, verified: bool, same_tree: bool) -> bool { current(expected, supplied) && verified && same_tree }
            pub fn next_generation(previous: u64) -> Option<u64> { previous.checked_add(1) }
        "#;
        let source = source.replace("available: u32", "available: usize");
        assert!(
            find_functions(&source)
                .unwrap_err()
                .contains("unexpected production signature")
        );
    }

    #[test]
    fn sha256_matches_published_known_answer() {
        assert_eq!(
            sha256(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let here = env::current_dir()?;
    let root = here
        .ancestors()
        .find(|candidate| {
            candidate
                .join("crates/scarlett-core/src/guards.rs")
                .is_file()
        })
        .ok_or("repository root with production guards was not found")?;
    let source_path = root.join("crates/scarlett-core/src/guards.rs");
    let here = root.join("rust/verified-factory/verify/verus-check");
    let output = here.join("target/production_guards.rs");
    let manifest_path = here.join("target/production_guards.json");
    let source = fs::read_to_string(&source_path)?;
    let extracted = find_functions(&source).map_err(std::io::Error::other)?;

    let mut generated = String::from("use vstd::prelude::*;\n\nverus! {\n\n");
    let mut manifest = String::from("{\n");
    for (index, item) in extracted.iter().enumerate() {
        let (_, _, postcondition) = SYMBOLS
            .iter()
            .find(|(name, _, _)| *name == item.name)
            .unwrap();
        let result_type = if item.name == "next_generation" {
            "Option<u64>"
        } else {
            "bool"
        };
        let body_hash = sha256(item.body.as_bytes())?;
        generated.push_str(&format!(
            "// Extracted from crates/scarlett-core/src/guards.rs:{}; body sha256={}.\npub fn {}({}) -> (result: {})\n    ensures\n",
            item.line, body_hash, item.name, item.parameters, result_type
        ));
        if item.name == "next_generation" {
            generated.push_str("        match result {\n            Some(next) => previous < u64::MAX && next == previous + 1,\n            None => previous == u64::MAX,\n        },\n");
        } else {
            generated.push_str(&format!("        {postcondition},\n"));
        }
        generated.push_str(item.body);
        generated.push_str("\n\n");

        if index != 0 {
            manifest.push_str(",\n");
        }
        manifest.push_str(&format!(
            "  \"{}\": {{\n    \"body_sha256\": \"{}\",\n    \"line\": {},\n    \"signature\": \"{}\",\n    \"source\": \"crates/scarlett-core/src/guards.rs\"\n  }}",
            item.name, body_hash, item.line, item.signature
        ));
        println!(
            "{}: crates/scarlett-core/src/guards.rs:{} body_sha256={}",
            item.name, item.line, body_hash
        );
    }
    generated.push_str("} // verus!\n");
    manifest.push_str("\n}\n");
    fs::create_dir_all(output.parent().unwrap())?;
    fs::write(&output, generated)?;
    fs::write(&manifest_path, manifest)?;
    println!("Extracted production bodies to {}", output.display());

    let status = Command::new("verus")
        .current_dir(here.join("target"))
        .args(["--no-cheating", "--crate-type", "lib", "--rlimit", "10000"])
        .arg(&output)
        .status()?;
    process::exit(status.code().unwrap_or(1));
}
