#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteMember {
    Absent,
    Function,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventSourceValue {
    NotObject,
    Object { connect_event_route: RouteMember },
}

pub fn is_platform_connect_event_source(value: EventSourceValue) -> bool {
    matches!(
        value,
        EventSourceValue::Object {
            connect_event_route: RouteMember::Function
        }
    )
}
