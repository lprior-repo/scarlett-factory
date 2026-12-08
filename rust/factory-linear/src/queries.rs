//! GraphQL query text. Generated from the captured Linear requests in tests/fixtures
//! (originals: @mastra/factory dist/integrations/linear/graphql.js). Byte-identical.

pub const ISSUE_FIELDS: &str = r#"
  id
  identifier
  number
  title
  description
  url
  priority
  priorityLabel
  labels { nodes { id name } }
  state { id name type }
  team { id key name }
  project { id }
  assignee { id name displayName email avatarUrl }
  creator { id name displayName email avatarUrl }
  createdAt
  updatedAt
  archivedAt"#;

pub const COMMENT_FIELDS: &str = r#"
  id
  body
  url
  issue { id identifier }
  user { id name displayName email avatarUrl }
  parent { id }
  createdAt
  updatedAt"#;

pub const PAGE_INFO: &str = "pageInfo { hasNextPage endCursor }";

pub const VIEWER: &str = r#"query Viewer { viewer { id organization { id name urlKey } } }"#;

pub const PROJECTS: &str = r#"query Projects($first: Int!, $after: String) {
      projects(first: $first, after: $after) {
        nodes { id name state teams(first: 25) { nodes { id key name } } }
        pageInfo { hasNextPage endCursor }
      }
    }"#;

pub const TEAMS: &str = r#"query Teams($first: Int!, $after: String) {
      teams(first: $first, after: $after) {
        nodes { id key name }
        pageInfo { hasNextPage endCursor }
      }
    }"#;

pub const ISSUE_ID: &str = r#"query IssueId($id: String!) { issue(id: $id) { id } }"#;

pub const COMMENT_CREATE: &str = r#"mutation CommentCreate($input: CommentCreateInput!) {
      commentCreate(input: $input) { success comment { 
  id
  body
  url
  issue { id identifier }
  user { id name displayName email avatarUrl }
  parent { id }
  createdAt
  updatedAt } }
    }"#;

pub const UPDATE_ISSUE_STATE: &str = r#"mutation UpdateIssueState($id: String!, $stateId: String!) {
      issueUpdate(id: $id, input: { stateId: $stateId }) { success }
    }"#;

pub const TEAM_STATES: &str = r#"query TeamStates($teamId: String!) {
      team(id: $teamId) { id states(first: 100) { nodes { id name type position } } }
    }"#;

pub const ISSUE_COMMENTS: &str = r#"query IssueComments($id: String!, $first: Int!, $after: String!) {
        issue(id: $id) {
          comments(first: $first, after: $after) { nodes { 
  id
  body
  url
  issue { id identifier }
  user { id name displayName email avatarUrl }
  parent { id }
  createdAt
  updatedAt } pageInfo { hasNextPage endCursor } }
        }
      }"#;

pub const ISSUE_DETAIL: &str = r#"query IssueDetail($id: String!, $commentsFirst: Int!) {
        issue(id: $id) {
          
  id
  identifier
  number
  title
  description
  url
  priority
  priorityLabel
  labels { nodes { id name } }
  state { id name type }
  team { id key name }
  project { id }
  assignee { id name displayName email avatarUrl }
  creator { id name displayName email avatarUrl }
  createdAt
  updatedAt
  archivedAt
          comments(first: $commentsFirst) { nodes { 
  id
  body
  url
  issue { id identifier }
  user { id name displayName email avatarUrl }
  parent { id }
  createdAt
  updatedAt } pageInfo { hasNextPage endCursor } }
        }
      }"#;

pub const INTAKE_HEAD: &str = "query Intake($first: Int!, $after: String, $stateTypes: [String!]";
pub const INTAKE_BODY_START: &str = "      issues(first: $first, after: $after, orderBy: updatedAt, filter: { state: { type: { in: $stateTypes } }";
