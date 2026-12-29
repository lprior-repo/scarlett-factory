//! The single Scarlett review note on a merge request.
//!
//! The note is the only state this lane keeps on GitLab, so it is written in a
//! fixed shape and parsed back strictly: a marker line, a verdict header naming
//! the reviewed head, and the findings. Anything that does not parse exactly
//! aborts publication instead of guessing. Ids and SHAs are validated before any
//! request so a malformed note or response can never be mistaken for a verdict.
use anyhow::{Result, ensure};
use serde_json::Value;

// The approval predicate is shared verbatim with the Verus proof in
// `verification/verus/gitlab-review/`: one macro, so the verified expression is
// the expression this file evaluates.
include!("../../../../verification/verus/gitlab-review/approval.rs");

const MARKER: &str = "<!-- scarlett-review -->";
const SHA_LEN: usize = 40;
const MAX_BODY: usize = 15_000;
/// Headroom kept for the "further findings omitted" trailer when the rendered
/// findings approach [`MAX_BODY`].
const OMITTED_RESERVE: usize = 64;
const HEADER_PREFIX: &str = "**Scarlett review: ";
const HEADER_SUFFIX: &str = "** for commit `";
const BASE_PREFIX: &str = "Local static review against base `";
const BASE_SUFFIX: &str = "`.";

/// A parsed verdict: note id, reviewed head, optional recorded base, full body.
type Verdict = (u64, String, Option<String>, String);

fn id(value: Option<&Value>, name: &str) -> Result<u64> {
    let n = value
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow::anyhow!("invalid {name}"))?;
    ensure!(n > 0, "invalid {name}");
    Ok(n)
}

fn sha(value: &str) -> bool {
    value.len() == SHA_LEN && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn printable(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|ch| {
            !ch.is_control()
                && !matches!(ch, '\u{2028}' | '\u{2029}')
                && !matches!(
                    ch,
                    '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
}

fn finding_text(text: &str) -> bool {
    let trimmed = text.trim();
    (8..=600).contains(&trimmed.chars().count())
}

/// Neutralises text quoted from reviewed code: no backtick can escape its span,
/// no `@` can notify anyone, and no marker can be forged.
fn inert(value: &Value, name: &str) -> Result<String> {
    let text = value
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("invalid {name}"))?;
    ensure!(printable(text) && !text.trim().is_empty(), "invalid {name}");
    Ok(text
        .replace('`', "'")
        .replace('@', "(at)")
        .replace("scarlett-review", "scarlett review"))
}

/// Whether a parsed verdict already covers exactly this revision. A verdict that
/// recorded no base still counts: it was published against this head, and the
/// base is revalidated separately against GitLab.
fn matches(found: &Verdict, base: &str, head: &str) -> bool {
    found.1.eq_ignore_ascii_case(head)
        && found
            .2
            .as_deref()
            .is_none_or(|b| b.eq_ignore_ascii_case(base))
}

fn verdict(notes: &[Value], author: u64) -> Result<Option<Verdict>> {
    let mut found = None;
    for note in notes {
        if note.get("system").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        ensure!(
            note.get("system").and_then(Value::as_bool) == Some(false),
            "invalid note system flag"
        );
        // Anyone else's note is not ours to judge, and a note whose author was
        // deleted cannot be attributed, so neither can block publication.
        let Some(note_author) = note
            .get("author")
            .and_then(|a| a.get("id"))
            .and_then(Value::as_u64)
        else {
            continue;
        };
        if note_author != author {
            continue;
        }
        let body = note
            .get("body")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("invalid note body"))?;
        if !body.starts_with(MARKER) {
            continue;
        }
        ensure!(
            found.is_none() && note.get("internal").and_then(Value::as_bool) == Some(false),
            "malformed or duplicate verdict"
        );
        let lines: Vec<&str> = body.lines().collect();
        ensure!(
            lines.len() > 1 && body.matches(MARKER).count() == 1 && lines[0] == MARKER,
            "malformed verdict"
        );
        let rest = lines[1]
            .strip_prefix(HEADER_PREFIX)
            .ok_or_else(|| anyhow::anyhow!("malformed verdict header"))?;
        let (kind, rest) = rest
            .split_once(HEADER_SUFFIX)
            .ok_or_else(|| anyhow::anyhow!("malformed verdict header"))?;
        ensure!(
            kind == "approved" || kind == "changes requested",
            "malformed verdict kind"
        );
        let head = rest
            .strip_suffix('`')
            .ok_or_else(|| anyhow::anyhow!("malformed verdict header"))?;
        ensure!(sha(head), "invalid verdict head");
        let mut base = None;
        for (index, line) in lines.iter().enumerate() {
            let declaration = line.starts_with("Local static review against base");
            if !declaration {
                continue;
            }
            ensure!(base.is_none(), "duplicate verdict base");
            ensure!(index == 3, "misplaced verdict base");
            let value = line
                .strip_prefix(BASE_PREFIX)
                .and_then(|s| s.strip_suffix(BASE_SUFFIX))
                .ok_or_else(|| anyhow::anyhow!("malformed verdict base"))?;
            ensure!(sha(value), "invalid verdict base");
            base = Some(value);
        }
        found = Some((
            id(note.get("id"), "note id")?,
            head.to_owned(),
            base.map(str::to_owned),
            body.to_owned(),
        ));
    }
    Ok(found)
}

/// Whether the note on the merge request already matches this revision.
///
/// The caller has validated the merge request revision, so this only reads the
/// notes: no revision check is repeated here.
pub(super) async fn current(
    client: &super::api::Client,
    author: u64,
    project: u64,
    iid: u64,
    base: &str,
    head: &str,
) -> Result<bool> {
    ensure!(sha(base) && sha(head), "invalid revision SHA");
    let found = verdict(&client.notes(project, iid).await?, author)?;
    Ok(found
        .as_ref()
        .is_some_and(|found| matches(found, base, head)))
}

fn body(
    base: &str,
    head: &str,
    count: usize,
    binaries: usize,
    findings: &[Value],
) -> Result<String> {
    ensure!(
        sha(base) && sha(head) && count > 0,
        "invalid review metadata"
    );
    let mut rendered = Vec::new();
    for finding in findings {
        let object = finding
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("finding is not an object"))?;
        let path = inert(
            object
                .get("file")
                .ok_or_else(|| anyhow::anyhow!("finding missing file"))?,
            "finding file",
        )?;
        let evidence_value = object
            .get("evidence")
            .ok_or_else(|| anyhow::anyhow!("finding missing evidence"))?;
        let impact_value = object
            .get("impact")
            .ok_or_else(|| anyhow::anyhow!("finding missing impact"))?;
        let evidence_text = evidence_value
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("invalid finding evidence"))?;
        let impact_text = impact_value
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("invalid finding impact"))?;
        ensure!(
            finding_text(evidence_text) && finding_text(impact_text),
            "finding text out of bounds"
        );
        let evidence = inert(evidence_value, "finding evidence")?;
        let impact = inert(impact_value, "finding impact")?;
        let evidence = evidence.trim();
        let impact = impact.trim();
        rendered.push(format!("- `{path}: {evidence} — {impact}`"));
    }
    let approved = review_approved!(rendered.len(), binaries);
    let mut lines = vec![
        MARKER.to_owned(),
        format!(
            "**Scarlett review: {}** for commit `{head}`",
            if approved {
                "approved"
            } else {
                "changes requested"
            }
        ),
        String::new(),
        format!("Local static review against base `{base}`."),
        format!("{count} files; {} candidate defects.", rendered.len()),
        "No tests run. Chunk boundaries may hide interactions. Human verification required;"
            .to_owned(),
        "this is not native GitLab approval.".to_owned(),
        String::new(),
    ];
    if binaries > 0 {
        lines.push(format!(
            "Please manually verify {binaries} binary changes; contents were not inspected."
        ));
    }
    if review_approved!(rendered.len(), binaries) {
        lines.push(
            "No concrete correctness regressions identified in the inspected text.".to_owned(),
        );
    }
    let mut length: usize = lines.iter().map(|line| line.len() + 1).sum();
    let finding_count = rendered.len();
    for (index, finding) in rendered.into_iter().enumerate() {
        if length + finding.len() + 1 + OMITTED_RESERVE > MAX_BODY {
            lines.push(format!(
                "{} further findings omitted for length.",
                finding_count - index
            ));
            break;
        }
        length += finding.len() + 1;
        lines.push(finding);
    }
    let result = lines.join("\n");
    ensure!(result.len() <= MAX_BODY, "review note too large");
    Ok(result)
}

pub(super) async fn publish(
    client: &super::api::Client,
    group: &str,
    author: u64,
    project: u64,
    iid: u64,
    base: &str,
    head: &str,
    count: usize,
    binaries: usize,
    findings: &[Value],
) -> Result<()> {
    ensure!(!group.is_empty(), "invalid group");
    let (live_base, _) = client.revision(group, project, iid, head).await?;
    ensure!(live_base == base, "merge request revision changed");
    let note_body = body(base, head, count, binaries, findings)?;
    let previous = verdict(&client.notes(project, iid).await?, author)?;
    if let Some(found) = &previous {
        if matches(found, base, head) && found.3 == note_body {
            return Ok(());
        }
    }
    let written = client
        .write(
            project,
            iid,
            previous.as_ref().map(|found| found.0),
            &note_body,
        )
        .await?;
    let (again_base, _) = client.revision(group, project, iid, head).await?;
    ensure!(
        again_base == base,
        "merge request changed during publication"
    );
    let after = verdict(&client.notes(project, iid).await?, author)?
        .ok_or_else(|| anyhow::anyhow!("published verdict not found"))?;
    ensure!(after.0 == written, "published verdict is a different note");
    ensure!(
        matches(&after, base, head) && after.3 == note_body,
        "published verdict mismatch"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const BASE: &str = "fedcba9876543210fedcba9876543210fedcba98";

    fn note(id: u64, author: u64, body: &str) -> Value {
        json!({"id": id, "author": {"id": author}, "body": body, "system": false, "internal": false})
    }

    fn finding(file: &str, evidence: &str, impact: &str) -> Value {
        json!({"file": file, "evidence": evidence, "impact": impact})
    }

    fn sample_finding() -> Value {
        finding(
            "src/lib.rs",
            "unwrap() on a None-returning lookup",
            "panics on a missing key",
        )
    }

    #[test]
    fn sha_requires_forty_hex_digits() {
        assert!(sha(HEAD));
        assert!(sha(BASE));
        assert!(!sha(""));
        assert!(!sha(&HEAD[..39]));
        assert!(!sha(&format!("{HEAD}0")));
        assert!(!sha(&format!("{}z", &HEAD[..39])));
    }

    #[test]
    fn ids_must_be_positive_integers() {
        assert_eq!(id(Some(&json!(7)), "note id").unwrap(), 7);
        assert!(id(Some(&json!(0)), "note id").is_err());
        assert!(id(Some(&json!(-1)), "note id").is_err());
        assert!(id(Some(&json!("7")), "note id").is_err());
        assert!(id(None, "note id").is_err());
    }

    #[test]
    fn inert_neutralises_markup_and_rejects_unsafe_text() {
        assert_eq!(
            inert(&json!("a `b` @team scarlett-review"), "x").unwrap(),
            "a 'b' (at)team scarlett review"
        );
        assert!(inert(&json!(""), "x").is_err());
        assert!(inert(&json!("   "), "x").is_err());
        assert!(inert(&json!("line\nbreak"), "x").is_err());
        assert!(inert(&json!("caf\u{e9}"), "x").is_ok());
        assert!(inert(&json!("path/\u{03bb}/file.rs"), "x").is_ok());
        assert!(inert(&json!("line\u{2028}break"), "x").is_err());
        assert!(inert(&json!("line\u{2029}break"), "x").is_err());
        assert!(inert(&json!("safe\u{202e}name"), "x").is_err());
        assert!(inert(&json!("safe\u{061c}name"), "x").is_err());
        assert!(inert(&json!("safe\u{200e}name"), "x").is_err());
        assert!(inert(&json!("safe\u{200f}name"), "x").is_err());
        assert!(inert(&json!(7), "x").is_err());
    }

    #[test]
    fn approved_body_round_trips() {
        let body = body(BASE, HEAD, 3, 0, &[]).expect("approved body");
        assert!(body.starts_with(MARKER));
        assert!(body.contains("**Scarlett review: approved** for commit `"));
        assert!(body.len() <= MAX_BODY);
        let found = verdict(&[note(1, 5, &body)], 5)
            .expect("parses")
            .expect("found");
        assert_eq!(found.0, 1);
        assert_eq!(found.1, HEAD);
        assert_eq!(found.2.as_deref(), Some(BASE));
        assert_eq!(found.3, body);
        assert!(matches(&found, BASE, HEAD));
    }

    #[test]
    fn changes_requested_body_round_trips() {
        let body = body(BASE, HEAD, 2, 0, &[sample_finding()]).expect("changes body");
        assert!(body.contains("**Scarlett review: changes requested** for commit `"));
        assert!(body.contains("src/lib.rs"));
        let found = verdict(&[note(9, 5, &body)], 5)
            .expect("parses")
            .expect("found");
        assert!(body.contains("1 candidate defects"));
        assert!(matches(&found, BASE, HEAD));
    }

    #[test]
    fn binary_changes_request_changes_without_findings() {
        let body = body(BASE, HEAD, 1, 2, &[]).expect("binary body");
        assert!(body.contains("**Scarlett review: changes requested**"));
        assert!(body.contains("verify 2 binary changes"));
        assert!(!body.contains("No concrete correctness regressions"));
    }

    #[test]
    fn body_rejects_bad_metadata_and_findings() {
        assert!(body(BASE, HEAD, 0, 0, &[]).is_err());
        assert!(body("short", HEAD, 1, 0, &[]).is_err());
        assert!(body(BASE, HEAD, 1, 0, &[json!("not an object")]).is_err());
        assert!(body(BASE, HEAD, 1, 0, &[json!({"file": "a"})]).is_err());
        assert!(
            body(BASE, HEAD, 1, 0, &[finding("a", "short", "tiny")]).is_err(),
            "under-length finding text is rejected"
        );
        assert!(
            body(
                BASE,
                HEAD,
                1,
                0,
                &[finding(
                    "a",
                    &"e".repeat(601),
                    "an impact that is long enough"
                )]
            )
            .is_err()
        );
        assert!(
            body(
                BASE,
                HEAD,
                1,
                0,
                &[finding(
                    "a",
                    "tab\there is a control char",
                    "an impact long enough"
                )]
            )
            .is_err()
        );
    }

    #[test]
    fn long_findings_are_truncated_within_the_body_limit() {
        let evidence = "e".repeat(500);
        let impact = "i".repeat(100);
        let findings: Vec<Value> = (0..400)
            .map(|n| finding(&format!("src/f{n}.rs"), &evidence, &impact))
            .collect();
        let body = body(BASE, HEAD, 400, 0, &findings).expect("truncated body");
        assert!(body.len() <= MAX_BODY, "body stays within the limit");
        assert!(body.contains("further findings omitted for length."));
        assert!(verdict(&[note(1, 5, &body)], 5).expect("parses").is_some());
    }

    #[test]
    fn findings_cannot_forge_the_marker_or_a_mention() {
        let forged = finding(
            "src/a.rs",
            "scarlett-review @team `<!-- scarlett-review -->`",
            "would notify everyone",
        );
        let body = body(BASE, HEAD, 1, 0, &[forged]).expect("sanitised body");
        assert_eq!(body.matches(MARKER).count(), 1);
        assert!(!body.contains('@'));
        assert!(verdict(&[note(1, 5, &body)], 5).expect("parses").is_some());
    }

    #[test]
    fn finding_bounds_use_trimmed_unicode_before_escaping() {
        let body = body(
            BASE,
            HEAD,
            1,
            0,
            &[finding("src/λ.rs", "  λλλλλλλλ  ", "  valid impact  ")],
        )
        .expect("trimmed character bounds accept Unicode");
        assert!(body.contains("src/λ.rs"));
    }

    #[test]
    fn verdict_rejects_malformed_misplaced_or_duplicate_base_lines() {
        let header = format!("{MARKER}\n**Scarlett review: approved** for commit `{HEAD}`");
        let malformed = format!("{header}\n\nLocal static review against base `{BASE}`oops.");
        let misplaced = format!("{header}\nLocal static review against base `{BASE}`.\n\ntext");
        let duplicate = format!(
            "{header}\n\nLocal static review against base `{BASE}`.\nLocal static review against base `{BASE}`."
        );
        for body in [malformed, misplaced, duplicate] {
            assert!(verdict(&[note(1, 5, &body)], 5).is_err());
        }
    }

    #[test]
    fn verdict_ignores_other_authors_and_system_notes() {
        let body = body(BASE, HEAD, 1, 0, &[]).expect("body");
        let notes = [
            note(1, 999, &body),
            json!({"id": 2, "author": {"id": 5}, "body": &body, "system": true, "internal": false}),
            note(3, 5, "just a human comment"),
        ];
        assert!(verdict(&notes, 5).expect("parses").is_none());
    }

    #[test]
    fn verdict_rejects_duplicate_or_internal_verdicts() {
        let body = body(BASE, HEAD, 1, 0, &[]).expect("body");
        let duplicate = [note(1, 5, &body), note(2, 5, &body)];
        assert!(verdict(&duplicate, 5).is_err());

        let internal = [
            json!({"id": 1, "author": {"id": 5}, "body": &body, "system": false, "internal": true}),
        ];
        assert!(verdict(&internal, 5).is_err());
    }

    #[test]
    fn verdict_rejects_malformed_headers_and_flags() {
        let cases = [
            format!("{MARKER}\n**Scarlett review: maybe** for commit `{HEAD}`"),
            format!("{MARKER}\n**Scarlett review: approved** for commit `{HEAD}"),
            format!("{MARKER}\n**Scarlett review: approved** for commit `short`"),
            format!("{MARKER}\nno header here"),
            MARKER.to_owned(),
            format!(
                "{MARKER}\n**Scarlett review: approved** for commit `{HEAD}`\n\nLocal static review against base `short`."
            ),
        ];
        for case in cases {
            assert!(
                verdict(&[note(1, 5, &case)], 5).is_err(),
                "accepted malformed verdict: {case:?}"
            );
        }

        let missing_flag = [json!({"id": 1, "author": {"id": 5}, "body": "plain"})];
        assert!(verdict(&missing_flag, 5).is_err());
        let unattributable = [json!({"id": 1, "body": "plain", "system": false})];
        assert!(
            verdict(&unattributable, 5).expect("skipped").is_none(),
            "a note with no author is skipped, not an error"
        );
    }

    #[test]
    fn verdict_without_a_base_line_still_matches_the_head() {
        let body =
            format!("{MARKER}\n**Scarlett review: approved** for commit `{HEAD}`\n\nno base line");
        let found = verdict(&[note(1, 5, &body)], 5)
            .expect("parses")
            .expect("found");
        assert!(found.2.is_none());
        assert!(matches(&found, BASE, HEAD));
        assert!(!matches(&found, BASE, &BASE));
    }

    #[test]
    fn matches_compares_case_insensitively_and_checks_the_base() {
        let found: Verdict = (1, HEAD.to_owned(), Some(BASE.to_owned()), String::new());
        assert!(matches(&found, BASE, HEAD));
        assert!(matches(&found, &BASE.to_uppercase(), &HEAD.to_uppercase()));
        assert!(!matches(&found, HEAD, HEAD), "recorded base must match");
        assert!(!matches(&found, BASE, BASE), "head must match");
        assert!(!matches(&found, BASE, &BASE[..39]));
    }
}
