use scarlett_flow::error::{Error, Result, parse_expression};

#[test]
fn io_error_from_std_preserves_message_and_kind() {
    let source = std::io::Error::new(std::io::ErrorKind::NotFound, "not found");
    let error = Error::from(source);
    assert!(error.to_string().contains("not found"));
    assert!(matches!(error, Error::Io(source) if source.kind() == std::io::ErrorKind::NotFound));
}

#[test]
fn result_alias_and_expression_parse_errors() {
    let success: Result<i32> = Ok(42);
    let failure: Result<i32> = Err(Error::Parse("bad".to_owned()));
    assert!(success.is_ok());
    assert_eq!(success.ok(), Some(42));
    assert!(failure.is_err());
    assert!(matches!(failure, Err(Error::Parse(message)) if message == "bad"));
    assert!(parse_expression("1").is_ok());
    assert!(matches!(parse_expression(""), Err(Error::Parse(message)) if message == "empty expression"));
}
