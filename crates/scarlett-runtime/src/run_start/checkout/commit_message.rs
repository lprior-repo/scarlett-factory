use super::{MAX_COMMIT_MESSAGE_BYTES, check_commit_message};

pub fn format(subject: &str, body: Option<&str>, trailers: &[(&str, &str)]) -> Result<String, String> {
    if subject.is_empty() || subject.contains(['\n', '\r']) {
        return Err("commit subject must be a nonempty single line".into());
    }
    check_commit_message(subject)?;
    let body = body
        .map(|body| body.trim_end_matches(['\r', '\n']))
        .filter(|body| !body.is_empty());
    if body.is_some_and(|body| {
        subject.len().checked_add(body.len()).and_then(|size| size.checked_add(2))
            .is_none_or(|size| size > MAX_COMMIT_MESSAGE_BYTES)
    }) {
        return Err("commit message exceeds maximum length".into());
    }
    let mut message = subject.to_owned();
    if let Some(body) = body {
        message.push_str("\n\n");
        message.push_str(body);
    }
    check_commit_message(&message)?;
    for &(key, value) in trailers {
        message = append_trailer(&message, key, value)?;
    }
    if trailers.is_empty() {
        message.push('\n');
        check_commit_message(&message)?;
    }
    Ok(message)
}

pub fn append_trailer(message: &str, key: &str, value: &str) -> Result<String, String> {
    check_commit_message(message)?;
    if key.is_empty()
        || !key.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        || value.contains(['\n', '\r', '\0'])
    {
        return Err("invalid commit trailer".into());
    }
    let message = message.trim_end_matches('\n');
    let has_trailers = message.rsplit_once("\n\n").is_some_and(|(_, block)| {
        block.lines().all(|line| {
            line.split_once(':').is_some_and(|(key, _)| {
                !key.is_empty()
                    && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        })
    });
    let separator = if has_trailers { "\n" } else { "\n\n" };
    let length = message.len().checked_add(separator.len())
        .and_then(|length| length.checked_add(key.len()))
        .and_then(|length| length.checked_add(value.len()))
        .and_then(|length| length.checked_add(3));
    if !length.is_some_and(|length| length <= MAX_COMMIT_MESSAGE_BYTES) {
        return Err("commit message exceeds maximum length".into());
    }
    Ok(format!("{message}{separator}{key}: {value}\n"))
}

#[cfg(test)]
mod tests {
    use super::{append_trailer, format};

    #[test]
    fn appends_to_existing_trailer_block() -> Result<(), String> {
        assert_eq!(append_trailer("Subject\n\nReviewed-by: A\n", "Checkpoint", "123")?,
            "Subject\n\nReviewed-by: A\nCheckpoint: 123\n");
        Ok(())
    }

    #[test]
    fn separates_body_from_first_trailer() -> Result<(), String> {
        assert_eq!(append_trailer("Subject\n\nDescription", "Checkpoint", "123")?,
            "Subject\n\nDescription\n\nCheckpoint: 123\n");
        Ok(())
    }

    #[test]
    fn formats_subject_without_extra_paragraphs() -> Result<(), String> {
        assert_eq!(format("Subject", None, &[])?, "Subject\n");
        Ok(())
    }

    #[test]
    fn formats_body_with_one_final_newline() -> Result<(), String> {
        assert_eq!(
            format("Initial commit", Some("Description here\r\n\r\n"), &[])?,
            "Initial commit\n\nDescription here\n"
        );
        Ok(())
    }

    #[test]
    fn formats_subject_and_multiple_trailers() -> Result<(), String> {
        assert_eq!(format("Subject", None, &[("Run", "123"), ("Firing", "4")])?,
            "Subject\n\nRun: 123\nFiring: 4\n");
        Ok(())
    }

    #[test]
    fn appends_trailer_to_simple_message_after_blank_line() -> Result<(), String> {
        assert_eq!(
            append_trailer("Initial commit", "My-Checkpoint", "abc123")?,
            "Initial commit\n\nMy-Checkpoint: abc123\n"
        );
        Ok(())
    }

    #[test]
    fn formats_body_and_trailer_paragraphs() -> Result<(), String> {
        assert_eq!(
            format("Initial commit", Some("Description here"), &[("My-Checkpoint", "abc123")])?,
            "Initial commit\n\nDescription here\n\nMy-Checkpoint: abc123\n"
        );
        Ok(())
    }
}
