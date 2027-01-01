use axum::Router;

use super::build;
use crate::units::parity::operations::Slice;

pub(super) fn router() -> Router {
    build(Slice::Ma16, &[], Router::new())
}
