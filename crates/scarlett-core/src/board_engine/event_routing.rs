use crate::board_engine::intake_routes::IntakeRoute;

pub fn is_pull_request_event(kind: &str) -> bool {
    kind.starts_with("pull_request.")
}

pub fn is_settling_pull_request_event(kind: &str) -> bool {
    matches!(kind, "pull_request.merged" | "pull_request.closed")
}

pub fn routes_handle_event(routes: &[IntakeRoute], event_kind: &str, board_id: &str) -> bool {
    routes.iter().any(|route| {
        route.target.board_key == board_id && route.on.iter().any(|on| on == event_kind)
    })
}

pub fn untrusted_pull_request_event(kind: &str, actor_trusted: Option<bool>) -> bool {
    is_pull_request_event(kind)
        && !is_settling_pull_request_event(kind)
        && actor_trusted != Some(true)
}

pub fn untrusted_linked_pull_request_event(
    kind: &str,
    card_source_kind: Option<&str>,
    pull_request_trusted: Option<bool>,
) -> bool {
    card_source_kind != Some("pull_request")
        && is_pull_request_event(kind)
        && !is_settling_pull_request_event(kind)
        && pull_request_trusted != Some(true)
}
