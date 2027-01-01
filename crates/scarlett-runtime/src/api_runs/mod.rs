mod follow;
mod pg_source;

use ulid::Ulid;
use uuid::Uuid;

pub use follow::{
    DEFAULT_BATCH, DEFAULT_BUFFER, DEFAULT_POLL, DEFAULT_STALL, EventSource, EventSubscription,
    FailureReason, FollowConfig, FollowEnd, FollowFrom, Following, ItemBody, Page, PageRequest,
    RunStatus, STREAM_PAGE_MAX, SourceError, StreamItem, follow, read_page,
};
pub use pg_source::PgEventSource;

pub fn ulid_to_uuid(value: Ulid) -> Uuid {
    Uuid::from_u128(value.0)
}

pub fn uuid_to_ulid(value: Uuid) -> Ulid {
    Ulid(value.as_u128())
}
