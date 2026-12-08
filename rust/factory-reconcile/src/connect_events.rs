//! `platform/foundation/connect-events.js`: `isPlatformConnectEventSource`, the duck-type check
//! that a value carries a `connectEventRoute` function.

/// The `connectEventRoute` member of a value that is a JavaScript object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteMember {
    Absent,
    Function,
    /// Present but not a function (a string, `null`, or any other non-function value).
    Other,
}

/// The shape of a value the check receives. Everything that is not an object (`undefined`,
/// `null`, primitives, functions) is `NotObject`; arrays are objects without the member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventSourceValue {
    NotObject,
    Object { connect_event_route: RouteMember },
}

/// Whether the value is an object whose `connectEventRoute` is a function.
pub fn is_platform_connect_event_source(value: EventSourceValue) -> bool {
    matches!(
        value,
        EventSourceValue::Object {
            connect_event_route: RouteMember::Function
        }
    )
}
