use serde_json::{Map, Value};

use crate::pg::workflow_summary_list::PerPage;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThreadOrderField {
    #[default]
    CreatedAt,
    UpdatedAt,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortDirection {
    Asc,
    #[default]
    Desc,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreadOrder {
    pub field: ThreadOrderField,
    pub direction: SortDirection,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ThreadFilter<'a> {
    pub resource_id: Option<&'a str>,
    pub metadata: Option<&'a Map<String, Value>>,
}

#[derive(Clone, Copy, Debug)]
pub struct ThreadListArgs<'a> {
    pub page: i64,
    pub per_page: Option<PerPage>,
    pub order_by: ThreadOrder,
    pub filter: ThreadFilter<'a>,
}
