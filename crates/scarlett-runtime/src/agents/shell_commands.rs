use std::sync::LazyLock;

use regex::Regex;

use crate::agents::js_text::{JS_WS_CLASS, js_trim};

static HEREDOC_START: LazyLock<Regex> = LazyLock::new(|| {
    compile(&format!(
        r#"<<-?[{ws}]*(?:'([A-Za-z_][A-Za-z0-9_]*)'|"([A-Za-z_][A-Za-z0-9_]*)"|([A-Za-z_][A-Za-z0-9_]*))"#,
        ws = JS_WS_CLASS
    ))
});

static GH_PR_CREATE: LazyLock<Regex> = LazyLock::new(|| {
    let ws = JS_WS_CLASS;
    compile(&format!(
        r"(?:^|\n|;|&&|\|\|)[{ws}]*gh[{ws}]+pr[{ws}]+create(?:[{ws}]|$)"
    ))
});

#[expect(
    clippy::expect_used,
    reason = "constant patterns, exercised by unit tests"
)]
fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("constant pattern compiles")
}

pub fn executable_command(command: &str) -> String {
    let mut lines_out: Vec<&str> = Vec::new();
    let mut delimiters: Vec<&str> = Vec::new();
    let mut delimiter_index = 0;
    let mut quote = None;
    for line in command.split('\n') {
        if let Some(end) = delimiters.get(delimiter_index) {
            if js_trim(line) == *end {
                delimiter_index += 1;
                if delimiter_index == delimiters.len() {
                    delimiters.clear();
                    delimiter_index = 0;
                }
            }
            continue;
        }
        lines_out.push(line);
        delimiters = heredoc_delimiters(line, &mut quote);
        delimiter_index = 0;
    }
    lines_out.join("\n")
}

fn heredoc_delimiters<'a>(line: &'a str, quote: &mut Option<u8>) -> Vec<&'a str> {
    let bytes = line.as_bytes();
    let mut delimiters = Vec::new();
    let mut index = 0;
    let mut word_started = false;
    while index < bytes.len() {
        let byte = bytes[index];
        match *quote {
            Some(b'\'') => {
                if byte == b'\'' {
                    *quote = None;
                }
                index += 1;
            }
            Some(b'"') => {
                if byte == b'\\' {
                    index = (index + 2).min(bytes.len());
                } else {
                    if byte == b'"' {
                        *quote = None;
                    }
                    index += 1;
                }
            }
            None => match byte {
                b'\\' => {
                    index = (index + 2).min(bytes.len());
                    word_started = true;
                }
                b'\'' | b'"' => {
                    *quote = Some(byte);
                    word_started = true;
                    index += 1;
                }
                b'#' if !word_started => break,
                b'<' if bytes.get(index + 1) == Some(&b'<') => {
                    if let Some(captures) = HEREDOC_START.captures_at(line, index)
                        && captures
                            .get(0)
                            .is_some_and(|matched| matched.start() == index)
                        && let Some(delimiter) = captures
                            .get(1)
                            .or_else(|| captures.get(2))
                            .or_else(|| captures.get(3))
                    {
                        delimiters.push(delimiter.as_str());
                        index = captures.get(0).map_or(index + 2, |m| m.end());
                        word_started = true;
                        continue;
                    }
                    index += 2;
                    word_started = false;
                }
                b' ' | b'\t' | b'\r' | b';' | b'&' | b'|' | b'(' | b')' | b'{' | b'}' => {
                    word_started = false;
                    index += 1;
                }
                _ => {
                    word_started = true;
                    index += 1;
                }
            },
            _ => {
                *quote = None;
            }
        }
    }
    delimiters
}

pub fn runs_pull_request_create(command: &str) -> bool {
    GH_PR_CREATE.is_match(&executable_command(command))
}

#[cfg(test)]
mod tests {
    use super::{executable_command, runs_pull_request_create};

    #[test]
    fn heredoc_operators_inside_quotes_and_comments_are_ignored() {
        let quoted = "echo '<<EOF' \"<<NEXT\"\ngh pr create";
        assert_eq!(executable_command(quoted), quoted);
        assert!(runs_pull_request_create(quoted));

        let comment = "echo done # cat <<EOF\ngh pr create";
        assert_eq!(executable_command(comment), comment);
        assert!(runs_pull_request_create(comment));
    }

    #[test]
    fn actual_heredoc_still_excludes_its_body_from_pr_detection() {
        let command = "cat <<'EOF'\ngh pr create\nEOF\necho done";
        assert_eq!(executable_command(command), "cat <<'EOF'\necho done");
        assert!(!runs_pull_request_create(command));
    }

    #[test]
    fn multiple_actual_heredocs_are_skipped_in_order() {
        let command =
            "cat <<FIRST <<'SECOND'\ngh pr create\nFIRST\ngh pr create\nSECOND\ngh pr create";
        assert_eq!(
            executable_command(command),
            "cat <<FIRST <<'SECOND'\ngh pr create"
        );
        assert!(runs_pull_request_create(command));
    }
}
