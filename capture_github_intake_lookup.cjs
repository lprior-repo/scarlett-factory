const { githubIntakeLookup } = require("/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules/@mastra/factory/dist/integrations/github/intake-lookup.js");

async function main() {
  const cases = [
    { name: "unsupported_url", url: "https://example.com/issue/1", connections: [], issueState: null, prState: null, permission: null, permissionError: null },
    { name: "unsupported_url_malformed", url: "https://github.com/bad url", connections: [], issueState: null, prState: null, permission: null, permissionError: null },
    { name: "not_linked", url: "https://github.com/myorg/myrepo/issues/42", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "otherorg/otherrepo", externalId: "789" } }
      ]}
    ], issueState: null, prState: null, permission: null, permissionError: null },
    { name: "no_linked_repos", url: "https://github.com/myorg/myrepo/issues/42", connections: [], issueState: null, prState: null, permission: null, permissionError: null },
    { name: "issue_found_trusted", url: "https://github.com/myorg/myrepo/issues/42", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: { title: "Fix the thing", url: "https://github.com/myorg/myrepo/issues/42", state: "open", author: "alice", createdAt: "2026-01-15T10:00:00Z", assignees: [{ login: "bob" }], labels: [{ name: "bug" }, { name: "priority:high" }] }, prState: null, permission: "write", permissionError: null },
    { name: "issue_found_not_trusted", url: "https://github.com/myorg/myrepo/issues/43", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: { title: "Feature request", url: "https://github.com/myorg/myrepo/issues/43", state: "open", author: "charlie", createdAt: "2026-01-16T12:00:00Z", assignees: [], labels: [{ name: "feature" }] }, prState: null, permission: "read", permissionError: null },
    { name: "issue_found_no_author", url: "https://github.com/myorg/myrepo/issues/44", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: { title: "Anonymous issue", url: "https://github.com/myorg/myrepo/issues/44", state: "open", author: null, createdAt: "2026-01-17T14:00:00Z", assignees: [], labels: [] }, prState: null, permission: null, permissionError: null },
    { name: "pr_found_trusted", url: "https://github.com/myorg/myrepo/pull/99", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: null, prState: { title: "Add feature", url: "https://github.com/myorg/myrepo/pull/99", state: "open", author: "alice", createdAt: "2026-01-18T09:00:00Z", assignees: [], labels: [{ name: "feature" }], draft: false, merged: false, requestedReviewers: [{ login: "bob" }, { login: "carol" }], headBranch: "feature-branch", baseBranch: "main" }, permission: "admin", permissionError: null },
    { name: "pr_found_draft", url: "https://github.com/myorg/myrepo/pull/100", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: null, prState: { title: "Draft PR", url: "https://github.com/myorg/myrepo/pull/100", state: "open", author: "dave", createdAt: "2026-01-19T11:00:00Z", assignees: [], labels: [], draft: true, merged: false, requestedReviewers: [], headBranch: "draft-branch", baseBranch: "main" }, permission: "write", permissionError: null },
    { name: "pr_found_merged", url: "https://github.com/myorg/myrepo/pull/101", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: null, prState: { title: "Merged PR", url: "https://github.com/myorg/myrepo/pull/101", state: "closed", author: "alice", createdAt: "2026-01-20T13:00:00Z", assignees: [], labels: [{ name: "done" }], draft: false, merged: true, requestedReviewers: [], headBranch: "merged-branch", baseBranch: "main" }, permission: "write", permissionError: null },
    { name: "issues_url_actually_pr", url: "https://github.com/myorg/myrepo/issues/200", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: null, prState: { title: "PR via issues URL", url: "https://github.com/myorg/myrepo/issues/200", state: "open", author: "eve", createdAt: "2026-01-21T15:00:00Z", assignees: [], labels: [], draft: false, merged: false, requestedReviewers: [], headBranch: "pr-branch", baseBranch: "main" }, permission: "write", permissionError: null },
    { name: "not_found", url: "https://github.com/myorg/myrepo/issues/999", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: null, prState: null, permission: null, permissionError: null },
    { name: "trust_lookup_error", url: "https://github.com/myorg/myrepo/issues/50", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: { title: "Issue with trust error", url: "https://github.com/myorg/myrepo/issues/50", state: "open", author: "frank", createdAt: "2026-01-22T17:00:00Z", assignees: [], labels: [] }, prState: null, permission: null, permissionError: "network error" },
    { name: "permission_null", url: "https://github.com/myorg/myrepo/issues/51", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: { title: "Issue with null permission", url: "https://github.com/myorg/myrepo/issues/51", state: "open", author: "grace", createdAt: "2026-01-23T19:00:00Z", assignees: [], labels: [] }, prState: null, permission: null, permissionError: null },
    { name: "case_insensitive_url", url: "https://github.com/MyOrg/MyRepo/issues/52", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: { title: "Case insensitive test", url: "https://github.com/MyOrg/MyRepo/issues/52", state: "open", author: "henry", createdAt: "2026-01-24T21:00:00Z", assignees: [], labels: [] }, prState: null, permission: "write", permissionError: null },
    { name: "url_with_query", url: "https://github.com/myorg/myrepo/issues/53?focus=discussion", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: { title: "URL with query", url: "https://github.com/myorg/myrepo/issues/53", state: "open", author: "ivan", createdAt: "2026-01-25T23:00:00Z", assignees: [], labels: [] }, prState: null, permission: "write", permissionError: null },
    { name: "repository_id_number", url: "https://github.com/myorg/myrepo/issues/54", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: { title: "Repo ID as number", url: "https://github.com/myorg/myrepo/issues/54", state: "open", author: "jane", createdAt: "2026-01-26T01:00:00Z", assignees: [], labels: [] }, prState: null, permission: "write", permissionError: null },
    { name: "unicode_digit", url: "https://github.com/myorg/myrepo/issues/４２", connections: [], issueState: null, prState: null, permission: null, permissionError: null },
    { name: "leading_bom", url: "\uFEFFhttps://github.com/myorg/myrepo/issues/55", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: { title: "BOM test", url: "https://github.com/myorg/myrepo/issues/55", state: "open", author: "kate", createdAt: "2026-01-27T03:00:00Z", assignees: [], labels: [] }, prState: null, permission: "write", permissionError: null },
    { name: "empty_author", url: "https://github.com/myorg/myrepo/issues/56", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: { title: "Empty author", url: "https://github.com/myorg/myrepo/issues/56", state: "open", author: "", createdAt: "2026-01-28T05:00:00Z", assignees: [], labels: [] }, prState: null, permission: null, permissionError: null },
    { name: "null_assignees", url: "https://github.com/myorg/myrepo/issues/57", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: { title: "Null assignees", url: "https://github.com/myorg/myrepo/issues/57", state: "open", author: "leo", createdAt: "2026-01-29T07:00:00Z", assignees: null, labels: null }, prState: null, permission: "write", permissionError: null },
    { name: "connections_error", url: "https://github.com/myorg/myrepo/issues/58", connections: null, connectionsError: "database error", issueState: null, prState: null, permission: null, permissionError: null },
    { name: "issue_fetch_error", url: "https://github.com/myorg/myrepo/issues/59", connections: [
      { installation: { externalId: "456" }, repositories: [
        { repository: { slug: "myorg/myrepo", externalId: "123" } }
      ]}
    ], issueState: null, issueError: "rate limited", prState: null, permission: null, permissionError: null }
  ];

  const results = [];

  for (const c of cases) {
    const calls = [];
    const deps = {
      sourceControl: () => ({
        connections: {
          listWithRepositories: async (scope) => {
            calls.push({ op: "listWithRepositories", args: { orgId: scope.orgId, factoryProjectIds: scope.factoryProjectIds } });
            if (c.connectionsError) throw new Error(c.connectionsError);
            return c.connections;
          }
        }
      }),
      fetchIssueState: async (read) => {
        calls.push({ op: "fetchIssueState", args: { installationId: read.installationId, repository: read.repository, number: read.number } });
        if (c.issueError) throw new Error(c.issueError);
        return c.issueState;
      },
      fetchPullRequestState: async (read) => {
        calls.push({ op: "fetchPullRequestState", args: { installationId: read.installationId, repository: read.repository, number: read.number } });
        if (c.prError) throw new Error(c.prError);
        return c.prState;
      },
      getRepositoryCollaboratorPermission: async (installationId, repository, login) => {
        calls.push({ op: "getRepositoryCollaboratorPermission", args: { installationId, repo: repository, login } });
        if (c.permissionError) throw new Error(c.permissionError);
        return c.permission;
      }
    };

    const lookup = githubIntakeLookup(deps);

    try {
      const result = await lookup.lookup({ orgId: "org-1", factoryProjectId: "proj-1" }, c.url);
      results.push({
        name: c.name,
        url: c.url,
        connections: c.connections,
        issueState: c.issueState,
        prState: c.prState,
        permission: c.permission,
        permissionError: c.permissionError,
        connectionsError: c.connectionsError,
        issueError: c.issueError,
        prError: c.prError,
        calls,
        result: { kind: "value", value: result }
      });
    } catch (e) {
      results.push({
        name: c.name,
        url: c.url,
        connections: c.connections,
        issueState: c.issueState,
        prState: c.prState,
        permission: c.permission,
        permissionError: c.permissionError,
        connectionsError: c.connectionsError,
        issueError: c.issueError,
        prError: c.prError,
        calls,
        result: { kind: "error", message: e.message }
      });
    }
  }

  console.log(JSON.stringify({ cases: results }, null, 2));
}

main().catch(e => { console.error(e); process.exit(1); });
