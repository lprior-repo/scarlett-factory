pub mod client;
pub mod controller;
pub mod graph;
pub mod refs;
pub mod screen;
pub mod types;
pub mod url;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KnowledgeRoute;

impl KnowledgeRoute {
    pub const PATH: &'static str = "/knowledge";
    pub const NAME: &'static str = "Knowledge";
    pub const PERMISSION: &'static str = "knowledge:read";
}
