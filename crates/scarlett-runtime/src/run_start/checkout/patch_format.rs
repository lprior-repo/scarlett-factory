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
        let range = |text: &str| {
            let (start, count) = match text.split_once(',') {
                Some((start, count)) => (start, count),
                None => (text, "1"),
            };
            let start = match start.parse() {
                Ok(start) => start,
                Err(_) => return None,
            };
            let count = match count.parse() {
                Ok(count) => count,
                Err(_) => return None,
            };
            Some((start, count))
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
    let next =
        match (index..lines.len()).find(|at| lines.get(*at).is_some_and(|line| !line.is_empty())) {
            Some(next) => next,
            None => lines.len(),
        };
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
    for line in lines.get(start..)? {
        if old >= header.old && new >= header.new {
            break;
        }
        match line.as_bytes().first() {
            None | Some(b' ') => (old, new) = (old + 1, new + 1),
            Some(b'-') => old += 1,
            Some(b'+') => new += 1,
            Some(b'\\') => {}
            _ => return None,
        }
        index += 1;
    }
    if old != header.old || new != header.new {
        return None;
    }
    let trailing = match lines.get(index..) {
        Some(rest) => rest
            .iter()
            .take_while(|line| line.starts_with('\\'))
            .count(),
        None => 0,
    };
    index += trailing;
    next_part(lines, index).map(|_| index)
}

fn trim_empty_tail(lines: &[&str], start: usize, end: usize) -> usize {
    let body = match lines.get(start..end) {
        Some(body) => body,
        None => return start,
    };
    match body.iter().rposition(|line| !line.is_empty()) {
        Some(last) => start + last + 1,
        None => start,
    }
}

fn recount_hunk<'a>(
    lines: &[&'a str],
    index: usize,
    header: &Header<'_>,
    output: &mut Vec<Cow<'a, str>>,
) -> Result<usize, String> {
    let start = index + 1;
    let mut end = start;
    if let Some(rest) = lines.get(start..) {
        for (offset, line) in rest.iter().enumerate() {
            let at = start + offset;
            if !matches!(
                line.as_bytes().first(),
                None | Some(b' ' | b'+' | b'-' | b'\\')
            ) || *line == "-- "
                || starts_file(lines, at)
            {
                break;
            }
            end = at + 1;
        }
    }
    let Some(following) = next_part(lines, end) else {
        return Err(format!(
            "Patch line {}: every hunk line must start with a space, + or -",
            end + 1
        ));
    };
    let end = trim_empty_tail(lines, start, end);
    let body = || lines.iter().skip(start).take(end - start);
    let count = |other: char| {
        body()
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
    output.extend(body().map(|line| Cow::Borrowed(*line)));
    Ok(following)
}

fn recount(patch: &str) -> Result<Cow<'_, str>, String> {
    let source = match patch.strip_suffix('\n') {
        Some(source) => source,
        None => patch,
    };
    let lines: Vec<&str> = source.split('\n').collect();
    let mut output: Vec<Cow<'_, str>> = Vec::with_capacity(lines.len());
    let mut changed = false;
    let mut index = 0;
    for _ in 0..=lines.len() {
        let Some(line) = lines.get(index) else {
            break;
        };
        if *line == "-- " {
            output.extend(lines.iter().skip(index).map(|line| Cow::Borrowed(*line)));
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
            let hunk = lines.iter().skip(index).take(end - index);
            output.extend(hunk.map(|line| Cow::Borrowed(*line)));
            index = end;
            continue;
        }
        index = recount_hunk(&lines, index, &header, &mut output)?;
        changed = true;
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
    let mut finished = false;
    for _ in 0..=envelope.len() {
        let line = match lines.next() {
            Some(line) => line,
            None => return Err(format!("The patch must finish with {END}")),
        };
        if line.trim_end() == END {
            finished = true;
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let mut body = Vec::new();
        for _ in 0..=envelope.len() {
            let Some(line) =
                lines.next_if(|line| !line.starts_with("*** ") || line.trim_end() == END_OF_FILE)
            else {
                break;
            };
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
    if !finished {
        return Err(format!("The patch must finish with {END}"));
    }
    if output.is_empty() {
        return Err("The patch changes no file".to_owned());
    }
    Ok(output)
}

fn checked_path(path: &str) -> Result<&str, String> {
    let path = path.trim();
    let path = match path.strip_prefix("./") {
        Some(path) => path,
        None => path,
    };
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
    let keep = match added.iter().rposition(|line| !line.trim().is_empty()) {
        Some(last) => last + 1,
        None => 0,
    };
    added.truncate(keep);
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
            hunk.existing(index, true)?;
        }
        at = chunk.start;
        for (kind, line) in &chunk.lines {
            if *kind == '+' {
                push_line(&mut hunk.text, '+', line);
                hunk.new += 1;
            } else {
                hunk.existing(at, *kind == ' ')?;
                at += 1;
            }
        }
    }
    for index in at..to {
        hunk.existing(index, true)?;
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
    fn existing(&mut self, index: usize, keep: bool) -> Result<(), String> {
        let Some(line) = self.file.get(index) else {
            return Err("Patch update referenced a line outside the file".to_owned());
        };
        let unterminated = !self.ends && index + 1 == self.file.len();
        self.old += 1;
        self.new += usize::from(keep);
        if !unterminated {
            push_line(&mut self.text, if keep { ' ' } else { '-' }, line);
            return Ok(());
        }
        push_line(&mut self.text, '-', line);
        self.text.push_str("\\ No newline at end of file\n");
        if keep {
            push_line(&mut self.text, '+', line);
        }
        Ok(())
    }
}

fn parse_section<'a>(
    path: &str,
    section: &[&'a str],
) -> Result<(Vec<(char, &'a str)>, bool), String> {
    let section = match section.iter().rposition(|line| !line.is_empty()) {
        Some(last) => match section.get(..last + 1) {
            Some(section) => section,
            None => return Err(format!("{path}: invalid patch section")),
        },
        None => &[],
    };
    let at_end = section
        .last()
        .is_some_and(|line| line.trim_end() == END_OF_FILE);
    let section = if at_end {
        match section.split_last() {
            Some((_, section)) => section,
            None => return Err(format!("{path}: invalid end-of-file marker")),
        }
    } else {
        section
    };
    let lines = section
        .iter()
        .map(|line| match line.as_bytes().first() {
            None => Ok((' ', *line)),
            Some(kind @ (b' ' | b'+' | b'-')) => match line.get(1..) {
                Some(text) => Ok((char::from(*kind), text)),
                None => Err(format!("{path}: invalid changed line: {line}")),
            },
            _ => Err(format!(
                "{path}: every changed line must start with a space, + or -: {line}"
            )),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((lines, at_end))
}

fn locate_chunks<'a>(
    path: &str,
    file: &[&str],
    body: &[&'a str],
) -> Result<Vec<Chunk<'a>>, String> {
    let mut chunks = Vec::new();
    let mut cursor = 0;
    let mut rest = body;
    for _ in 0..=body.len() {
        let Some(first) = rest.first() else {
            break;
        };
        let mut anchored = false;
        if let Some(anchor) = first.strip_prefix("@@") {
            rest = match rest.get(1..) {
                Some(rest) => rest,
                None => return Err(format!("{path}: invalid patch section")),
            };
            let anchor = anchor.trim();
            if !anchor.is_empty() && Header::parse(first).is_none() {
                cursor = (cursor..file.len())
                    .find(|index| file.get(*index).is_some_and(|line| line.trim() == anchor))
                    .ok_or_else(|| format!("{path}: no line matches the @@ marker: {anchor}"))?;
                anchored = true;
            }
        }
        let size = match rest.iter().position(|line| line.starts_with("@@")) {
            Some(size) => size,
            None => rest.len(),
        };
        let (section, following) = rest.split_at(size);
        rest = following;
        let (lines, at_end) = parse_section(path, section)?;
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
            match last {
                Some(last) => last.max(cursor),
                None => cursor,
            }
        } else {
            cursor
        };
        last.into_iter()
            .flat_map(move |last| first..=last)
            .filter(move |start| {
                file.get(*start..).is_some_and(|candidate| {
                    old.iter().zip(candidate).all(|(old, line)| same(old, line))
                })
            })
    };
    let exact: fn(&str, &str) -> bool = |old, line| old == line;
    let trimmed: fn(&str, &str) -> bool = |old, line| old.trim_end() == line.trim_end();
    for same in [exact, trimmed] {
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
