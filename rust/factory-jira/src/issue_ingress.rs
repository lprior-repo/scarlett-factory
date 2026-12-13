#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngressIssue {
    pub id: String,
    pub identifier: String,
    pub title: String,
    pub url: String,
    pub state: String,
    pub state_type: String,
    pub priority_label: String,
    pub assignee: Option<String>,
    pub author: Option<String>,
    pub project: Option<String>,
    pub site: Option<String>,
    pub labels: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedIssue {
    pub identifier: String,
    pub title: String,
    pub url: String,
    pub state: Option<String>,
    pub state_type: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    pub author: Option<String>,
    pub source: Option<String>,
    pub labels: Option<Vec<String>>,
    pub created_at: String,
    pub updated_at: String,
}

pub fn issue_to_ingress(issue_ref: &str, issue: &ListedIssue) -> IngressIssue {
    IngressIssue {
        id: issue_ref.to_owned(),
        identifier: issue.identifier.clone(),
        title: issue.title.clone(),
        url: issue.url.clone(),
        state: issue.state.clone().unwrap_or_default(),
        state_type: issue.state_type.clone().unwrap_or_default(),
        priority_label: issue.priority.clone().unwrap_or_default(),
        assignee: issue.assignee.clone(),
        author: issue.author.clone(),
        project: issue.source.clone(),
        site: None,
        labels: issue.labels.clone().unwrap_or_default(),
        created_at: issue.created_at.clone(),
        updated_at: issue.updated_at.clone(),
    }
}
