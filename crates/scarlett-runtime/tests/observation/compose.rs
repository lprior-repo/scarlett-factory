use scarlett_runtime::observation::observe::compose::{ComposeError, build_message_range};

#[test]
fn message_range_of_no_messages_is_an_error() {
    assert_eq!(build_message_range(&[]), Err(ComposeError::NoMessages));
}
