
use crate::linear::intake::{LinearIssue, };

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueComment {
    pub author: Option<String>,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueDetail {
    pub issue: LinearIssue,
    pub description: Option<String>,
    pub comments: Vec<IssueComment>,
}
