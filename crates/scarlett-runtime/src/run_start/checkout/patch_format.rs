use std::borrow::Cow;

const CONTEXT: usize = 3;
const BEGIN: &str = "*** Begin Patch";
const END: &str = "*** End Patch";
const END_OF_FILE: &str = "*** End of File";

pub fn unified(
    patch: &str,
    read: impl Fn(&str) -> Result<String, String>,
) -> Result<Cow<'_, str>, String> {
    let envelope = patch.trim();
    if envelope.starts_with(BEGIN) {
        convert(envelope, read).map(Cow::Owned)
    } else {
        recount(patch)
    }
}

struct Header<'a> {
    old_start: usize,
    old: usize,
    new_start: usize,
    new: usize,
    tail: &'a str,
}

impl<'a> Header<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let (ranges, tail) = line.strip_prefix("@@ -")?.split_once(" @@")?;
        let (old, new) = ranges.split_once(" +")?;
        let range = |text: &str| match text.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((text.parse().ok()?, 1)),
        };
        let (old_start, old) = range(old)?;
        let (new_start, new) = range(new)?;
        Some(Self {
            old_start,
            old,
            new_start,
            new,
            tail,
        })
    }
}

fn starts_file(lines: &[&str], index: usize) -> bool {
    let starts = |offset: usize, prefix: &str| {
        lines
            .get(index + offset)
            .is_some_and(|line| line.starts_with(prefix))
    };
    starts(0, "diff ") || (starts(0, "--- ") && starts(1, "+++ ") && starts(2, "@@ "))
}

fn next_part(lines: &[&str], index: usize) -> Option<usize> {
    let next = (index..lines.len())
        .find(|at| !lines[*at].is_empty())
        .unwrap_or(lines.len());
    let ends = lines.get(next).is_none_or(|line| {
        line.starts_with("@@")
            || *line == "-- "
            || line.starts_with("Index: ")
            || starts_file(lines, next)
    });
    ends.then_some(next)
}

fn counted_end(lines: &[&str], start: usize, header: &Header<'_>) -> Option<usize> {
    let (mut old, mut new, mut index) = (0, 0, start);
    while old < header.old || new < header.new {
        match lines.get(index)?.as_bytes().first() {
            None | Some(b' ') => (old, new) = (old + 1, new + 1),
            Some(b'-') => old += 1,
            Some(b'+') => new += 1,
            Some(b'\\') => {}
            _ => return None,
        }
        index += 1;
    }
    while lines.get(index).is_some_and(|line| line.starts_with('\\')) {
        index += 1;
    }
    (old == header.old && new == header.new && next_part(lines, index).is_some()).then_some(index)
}

fn recount(patch: &str) -> Result<Cow<'_, str>, String> {
    let lines: Vec<&str> = patch
        .strip_suffix('\n')
        .unwrap_or(patch)
        .split('\n')
        .collect();
    let mut output: Vec<Cow<'_, str>> = Vec::with_capacity(lines.len());
    let mut changed = false;
    let mut index = 0;
    while let Some(line) = lines.get(index) {
        if *line == "-- " {
            output.extend(lines[index..].iter().map(|line| Cow::Borrowed(*line)));
            break;
        }
        if !line.starts_with("@@") {
            output.push(Cow::Borrowed(line));
            index += 1;
            continue;
        }
        let header = Header::parse(line).ok_or_else(|| {
            format!(
                "Patch line {}: write the hunk header as @@ -start,count +start,count @@",
                index + 1
            )
        })?;
        let start = index + 1;
        if let Some(end) = counted_end(&lines, start, &header) {
            output.extend(lines[index..end].iter().map(|line| Cow::Borrowed(*line)));
            index = end;
            continue;
        }
        let mut end = start;
        while lines.get(end).is_some_and(|line| {
            matches!(
                line.as_bytes().first(),
                None | Some(b' ' | b'+' | b'-' | b'\\')
            ) && *line != "-- "
                && !starts_file(&lines, end)
        }) {
            end += 1;
        }
        let Some(following) = next_part(&lines, end) else {
            return Err(format!(
                "Patch line {}: every hunk line must start with a space, + or -",
                end + 1
            ));
        };
        while end > start && lines[end - 1].is_empty() {
            end -= 1;
        }
        let body = &lines[start..end];
        let count = |other: char| {
            body.iter()
                .filter(|line| !line.starts_with([other, '\\']))
                .count()
        };
        output.push(Cow::Owned(format!(
            "@@ -{},{} +{},{} @@{}",
            header.old_start,
            count('+'),
            header.new_start,
            count('-'),
            header.tail
        )));
        output.extend(body.iter().map(|line| Cow::Borrowed(*line)));
        changed = true;
        index = following;
    }
    if !changed {
        return Ok(Cow::Borrowed(patch));
    }
    let mut text = output.join("\n");
    text.push('\n');
    Ok(Cow::Owned(text))
}

fn convert(
    envelope: &str,
    read: impl Fn(&str) -> Result<String, String>,
) -> Result<String, String> {
    let mut lines = envelope.split('\n').skip(1).peekable();
    let mut output = String::new();
    loop {
        let line = lines
            .next()
            .ok_or_else(|| format!("The patch must finish with {END}"))?;
        if line.trim_end() == END {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let mut body = Vec::new();
        while let Some(line) =
            lines.next_if(|line| !line.starts_with("*** ") || line.trim_end() == END_OF_FILE)
        {
            body.push(line);
        }
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            add_file(&mut output, checked_path(path)?, &body)?;
        } else if let Some(path) = line.strip_prefix("*** Delete File: ") {
            let path = checked_path(path)?;
            delete_file(&mut output, path, &read(path)?);
        } else if let Some(path) = line.strip_prefix("*** Update File: ") {
            let path = checked_path(path)?;
            update_file(&mut output, path, &read(path)?, &body)?;
        } else {
            return Err(format!(
                "Unsupported patch line: {line}. Use *** Add File, *** Update File or *** Delete File"
            ));
        }
    }
    if output.is_empty() {
        return Err("The patch changes no file".to_owned());
    }
    Ok(output)
}

fn checked_path(path: &str) -> Result<&str, String> {
    let path = path.trim();
    let path = path.strip_prefix("./").unwrap_or(path);
    if path.is_empty()
        || path
            .split('/')
            .any(|part| matches!(part, "" | "." | ".." | ".git"))
    {
        return Err(format!(
            "Use a file path relative to the repository root: {path}"
        ));
    }
    Ok(path)
}

fn add_file(output: &mut String, path: &str, body: &[&str]) -> Result<(), String> {
    let mut added = body
        .iter()
        .filter(|line| !line.is_empty())
        .map(|line| {
            line.strip_prefix('+')
                .ok_or_else(|| format!("{path}: every line of an added file must start with +"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    while added.last().is_some_and(|line| line.trim().is_empty()) {
        added.pop();
    }
    output.push_str(&format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\n"
    ));
    if !added.is_empty() {
        output.push_str(&format!(
            "--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n",
            added.len()
        ));
        for line in added {
            push_line(output, '+', line);
        }
    }
    Ok(())
}

fn delete_file(output: &mut String, path: &str, content: &str) {
    let (lines, ends) = file_lines(content);
    if lines.is_empty() {
        // Git refuses a hunk that removes no lines.
        output.push_str(&format!(
            "diff --git a/{path} b/{path}\ndeleted file mode 100644\n"
        ));
        return;
    }
    output.push_str(&format!(
        "--- a/{path}\n+++ /dev/null\n@@ -1,{} +0,0 @@\n",
        lines.len()
    ));
    for line in lines {
        push_line(output, '-', line);
    }
    if !ends {
        output.push_str("\\ No newline at end of file\n");
    }
}

fn file_lines(content: &str) -> (Vec<&str>, bool) {
    if content.is_empty() {
        return (Vec::new(), true);
    }
    match content.strip_suffix('\n') {
        Some(body) => (body.split('\n').collect(), true),
        None => (content.split('\n').collect(), false),
    }
}

fn push_line(output: &mut String, kind: char, line: &str) {
    output.push(kind);
    output.push_str(line);
    output.push('\n');
}

struct Chunk<'a> {
    start: usize,
    old: usize,
    lines: Vec<(char, &'a str)>,
}

fn update_file(
    output: &mut String,
    path: &str,
    content: &str,
    body: &[&str],
) -> Result<(), String> {
    let (file, ends) = file_lines(content);
    let chunks = locate_chunks(path, &file, body)?;
    let (Some(first), Some(last)) = (chunks.first(), chunks.last()) else {
        return Err(format!("{path}: the update changes nothing"));
    };
    let from = first.start.saturating_sub(CONTEXT);
    let to = (last.start + last.old + CONTEXT).min(file.len());
    let mut hunk = Hunk {
        file: &file,
        ends,
        text: String::new(),
        old: 0,
        new: 0,
    };
    let mut at = from;
    for chunk in &chunks {
        for index in at..chunk.start {
            hunk.existing(index, true);
        }
        at = chunk.start;
        for (kind, line) in &chunk.lines {
            if *kind == '+' {
                push_line(&mut hunk.text, '+', line);
                hunk.new += 1;
            } else {
                hunk.existing(at, *kind == ' ');
                at += 1;
            }
        }
    }
    for index in at..to {
        hunk.existing(index, true);
    }
    let start = |count: usize| if count == 0 { from } else { from + 1 };
    output.push_str(&format!(
        "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -{},{} +{},{} @@\n{}",
        start(hunk.old),
        hunk.old,
        start(hunk.new),
        hunk.new,
        hunk.text
    ));
    Ok(())
}

struct Hunk<'a> {
    file: &'a [&'a str],
    ends: bool,
    text: String,
    old: usize,
    new: usize,
}

impl Hunk<'_> {
    fn existing(&mut self, index: usize, keep: bool) {
        let line = self.file[index];
        let unterminated = !self.ends && index + 1 == self.file.len();
        self.old += 1;
        self.new += usize::from(keep);
        if !unterminated {
            push_line(&mut self.text, if keep { ' ' } else { '-' }, line);
            return;
        }
        push_line(&mut self.text, '-', line);
        self.text.push_str("\\ No newline at end of file\n");
        if keep {
            push_line(&mut self.text, '+', line);
        }
    }
}

fn locate_chunks<'a>(
    path: &str,
    file: &[&str],
    body: &[&'a str],
) -> Result<Vec<Chunk<'a>>, String> {
    let mut chunks = Vec::new();
    let mut cursor = 0;
    let mut rest = body;
    while let Some(first) = rest.first() {
        let mut anchored = false;
        if let Some(anchor) = first.strip_prefix("@@") {
            rest = &rest[1..];
            let anchor = anchor.trim();
            if !anchor.is_empty() && Header::parse(first).is_none() {
                cursor = (cursor..file.len())
                    .find(|index| file[*index].trim() == anchor)
                    .ok_or_else(|| format!("{path}: no line matches the @@ marker: {anchor}"))?;
                anchored = true;
            }
        }
        let size = rest
            .iter()
            .position(|line| line.starts_with("@@"))
            .unwrap_or(rest.len());
        let (mut section, following) = rest.split_at(size);
        rest = following;
        while section.last().is_some_and(|line| line.is_empty()) {
            section = &section[..section.len() - 1];
        }
        let at_end = section
            .last()
            .is_some_and(|line| line.trim_end() == END_OF_FILE);
        if at_end {
            section = &section[..section.len() - 1];
        }
        let lines = section
            .iter()
            .map(|line| match line.as_bytes().first() {
                None => Ok((' ', *line)),
                Some(kind @ (b' ' | b'+' | b'-')) => Ok((char::from(*kind), &line[1..])),
                _ => Err(format!(
                    "{path}: every changed line must start with a space, + or -: {line}"
                )),
            })
            .collect::<Result<Vec<_>, _>>()?;
        if lines.iter().all(|(kind, _)| *kind == ' ') {
            continue;
        }
        let old: Vec<&str> = lines
            .iter()
            .filter(|(kind, _)| *kind != '+')
            .map(|(_, line)| *line)
            .collect();
        let start = locate(path, file, &old, cursor, anchored, at_end)?;
        cursor = start + old.len();
        chunks.push(Chunk {
            start,
            old: old.len(),
            lines,
        });
    }
    Ok(chunks)
}

/// Folds the typographic characters a model writes for plain ones. The passes
/// in `locate` and this table are ported from Pebble's `apply_patch`, which
/// took them from OpenAI's Codex (Apache-2.0).
fn plain_char(c: char) -> char {
    match c {
        '\u{2018}'..='\u{201B}' => '\'',
        '\u{201C}'..='\u{201F}' => '"',
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
        other => other,
    }
}

fn locate(
    path: &str,
    file: &[&str],
    old: &[&str],
    cursor: usize,
    anchored: bool,
    at_end: bool,
) -> Result<usize, String> {
    if old.is_empty() {
        return if at_end || file.is_empty() {
            Ok(file.len())
        } else {
            Err(format!(
                "{path}: include an unchanged line next to the added lines to show where they belong"
            ))
        };
    }
    let last = file.len().checked_sub(old.len());
    let candidates = |same: fn(&str, &str) -> bool| {
        let first = if at_end {
            last.unwrap_or(0).max(cursor)
        } else {
            cursor
        };
        last.into_iter()
            .flat_map(move |last| first..=last)
            .filter(move |start| {
                old.iter()
                    .zip(&file[*start..])
                    .all(|(old, line)| same(old, line))
            })
    };
    let exact: fn(&str, &str) -> bool = |old, line| old == line;
    let trimmed: fn(&str, &str) -> bool = |old, line| old.trim_end() == line.trim_end();
    let unindented: fn(&str, &str) -> bool = |old, line| old.trim() == line.trim();
    let plain: fn(&str, &str) -> bool = |old, line| {
        let plain = |text: &str| text.trim().chars().map(plain_char).collect::<String>();
        plain(old) == plain(line)
    };
    for same in [exact, trimmed, unindented, plain] {
        let mut found = candidates(same);
        if let Some(start) = found.next() {
            if !anchored && found.next().is_some() {
                return Err(format!(
                    "{path}: the lines to change occur more than once; include more unchanged lines around them"
                ));
            }
            return Ok(start);
        }
    }
    Err(format!(
        "{path}: these lines are not in the file after line {cursor}:\n{}",
        old.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn applied(before: &[(&str, &str)], patch: &str) -> Result<tempfile::TempDir, String> {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        for (path, content) in before {
            std::fs::write(dir.path().join(path), content).map_err(|error| error.to_string())?;
        }
        let read = |path: &str| {
            std::fs::read_to_string(dir.path().join(path)).map_err(|error| error.to_string())
        };
        let patch = unified(patch, read)?;
        let mut child = Command::new("git")
            .args(["apply", "--whitespace=error", "-"])
            .current_dir(dir.path())
            .env("GIT_CEILING_DIRECTORIES", "/")
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| error.to_string())?;
        child
            .stdin
            .take()
            .ok_or("no stdin")?
            .write_all(patch.as_bytes())
            .map_err(|error| error.to_string())?;
        let output = child
            .wait_with_output()
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(dir)
        } else {
            Err(format!(
                "{}\n{patch}",
                String::from_utf8_lossy(&output.stderr)
            ))
        }
    }

    fn content(dir: &tempfile::TempDir, path: &str) -> std::io::Result<String> {
        std::fs::read_to_string(dir.path().join(path))
    }

    #[test]
    fn a_wrong_line_count_does_not_drop_the_last_line() -> TestResult {
        let dir = applied(
            &[],
            "--- /dev/null\n+++ b/a.rs\n@@ -0,0 +1,2 @@\n+one\n+two\n+three\n\n",
        )?;
        assert_eq!(content(&dir, "a.rs")?, "one\ntwo\nthree\n");
        let dir = applied(
            &[("a", "1\n2\n3\n"), ("b", "x\n")],
            "--- a/a\n+++ b/a\n@@ -1,9 +1,9 @@\n 1\n-2\n+two\n 3\n--- a/b\n+++ b/b\n@@ -1 +1,7 @@\n-x\n+y\n+z\n",
        )?;
        assert_eq!(content(&dir, "a")?, "1\ntwo\n3\n");
        assert_eq!(content(&dir, "b")?, "y\nz\n");
        Ok(())
    }

    #[test]
    fn a_correct_unified_diff_stays_byte_identical() {
        for patch in [
            "--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n",
            "--- a/a\n+++ b/a\n@@ -1 +1 @@ fn main()\n-x\n+y",
            "--- a/q.sql\n+++ b/q.sql\n@@ -1,2 +1,2 @@\n--- old\n+++ new\n x\n@@ -9 +9 @@\n-a\n+b\n",
            "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,2 +1,2 @@\n-x\n+y\n\n-- \n2.51.0\n",
            "--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n\\ No newline at end of file\n+y\n\\ No newline at end of file\n",
        ] {
            let result = unified(patch, |_| Err("read".to_owned()));
            assert!(
                matches!(result, Ok(Cow::Borrowed(same)) if same == patch),
                "{patch}"
            );
        }
    }

    #[test]
    fn lines_git_would_ignore_are_refused() {
        for patch in [
            "--- a/a\n+++ b/a\n@@ -1 +1,2 @@\n-x\n+y\nforgotten plus\n",
            "--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n@@\n-p\n+q\n",
            "*** Begin Patch\n*** Add File: a\n+x\n",
            "*** Begin Patch\n*** Add File: a\nx\n*** End Patch",
            "*** Begin Patch\n*** Add File: ../a\n+x\n*** End Patch",
            "*** Begin Patch\n*** Rename File: a\n*** End Patch",
            "*** Begin Patch\n*** End Patch",
        ] {
            assert!(applied(&[("a", "x\np\n")], patch).is_err(), "{patch}");
        }
    }

    #[test]
    fn an_envelope_adds_updates_and_deletes_files() -> TestResult {
        let old = "fn a() {\n    1\n}\n\nfn b() {\n    1\n}\n\nfn c() {\n    3\n}\n";
        let dir = applied(
            &[("lib.rs", old), ("gone", "bye")],
            "*** Begin Patch\n*** Add File: new.rs\n+fn n() {}\n+\n+fn m() {}\n+\n*** Update File: lib.rs\n@@ fn b() {\n-    1\n+    2\n }\n@@\n fn c() {\n-    3\n+    4\n+    5\n }\n*** Delete File: gone\n*** End Patch",
        )?;
        assert_eq!(content(&dir, "new.rs")?, "fn n() {}\n\nfn m() {}\n");
        assert_eq!(
            content(&dir, "lib.rs")?,
            "fn a() {\n    1\n}\n\nfn b() {\n    2\n}\n\nfn c() {\n    4\n    5\n}\n"
        );
        assert!(!dir.path().join("gone").exists());
        Ok(())
    }

    #[test]
    fn an_envelope_edits_file_ends_and_empty_files() -> TestResult {
        let update =
            |body: &str| format!("*** Begin Patch\n*** Update File: a\n{body}\n*** End Patch\n");
        for (before, body, after) in [
            ("x\ny", "@@\n x\n y\n+z", "x\ny\nz\n"),
            ("x\ny", "@@\n-x\n+w\n y", "w\ny\n"),
            ("x\ny", "@@\n x\n-y", "x\n"),
            ("x\n", "@@\n+y\n*** End of File", "x\ny\n"),
            ("", "@@\n+y", "y\n"),
            ("x  \ny\n", "@@\n x\n-y\n+z", "x  \nz\n"),
            (
                "1\n2\n3\n4\n5\n6\n7\n8\n9\n",
                "@@ -2,1 +2,1 @@\n-2\n+two\n@@\n-8\n+eight",
                "1\ntwo\n3\n4\n5\n6\n7\neight\n9\n",
            ),
        ] {
            assert_eq!(
                content(&applied(&[("a", before)], &update(body))?, "a")?,
                after,
                "{body}"
            );
        }
        Ok(())
    }

    #[test]
    fn deleting_an_empty_file_applies_beside_other_changes() -> TestResult {
        let dir = applied(
            &[("a", "x\n"), ("empty", ""), ("full", "y\n")],
            "*** Begin Patch\n*** Delete File: empty\n*** Update File: a\n@@\n-x\n+z\n*** Delete File: full\n*** End Patch",
        )?;
        assert!(!dir.path().join("empty").exists());
        assert!(!dir.path().join("full").exists());
        assert_eq!(content(&dir, "a")?, "z\n");
        Ok(())
    }

    #[test]
    fn a_patch_survives_lost_indentation_and_curly_quotes() -> TestResult {
        let old = "fn a() {\n    say(\"it's - ok\");\n}\n";
        for quoted in [
            "say(\"it's - ok\");",
            "    say(\u{201C}it\u{2019}s \u{2013} ok\u{201D});",
        ] {
            let patch = format!(
                "*** Begin Patch\n*** Update File: a\n@@\n-{quoted}\n+    done();\n*** End Patch"
            );
            let dir = applied(&[("a", old)], &patch)?;
            assert_eq!(
                content(&dir, "a")?,
                "fn a() {\n    done();\n}\n",
                "{quoted}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_loose_match_in_two_places_is_refused() {
        let patch = "*** Begin Patch\n*** Update File: a\n@@\n-x\n+y\n*** End Patch";
        let error = applied(&[("a", "  x\n    x\n")], patch)
            .err()
            .unwrap_or_default();
        assert!(error.contains("more than once"), "{error}");
    }

    #[test]
    fn unclear_positions_are_refused_with_the_reason() {
        let update =
            |body: &str| format!("*** Begin Patch\n*** Update File: a\n{body}\n*** End Patch");
        for (body, reason) in [
            ("@@\n-x\n+y", "more than once"),
            ("@@\n-absent\n+y", "not in the file"),
            ("@@ missing\n-x\n+y", "no line matches"),
            ("@@\n+y", "include an unchanged line"),
            ("@@\n x", "changes nothing"),
        ] {
            let error = applied(&[("a", "x\nm\nx\n")], &update(body))
                .err()
                .unwrap_or_default();
            assert!(error.contains(reason), "{body}: {error}");
        }
    }
}
