# App replay

Build: `/tmp/gitlab-merge-request-replay.0dMVkn/run-native`

Passed: 0/1

Fallback rate: 0.0% (0/1 cases answered by the original)

## Distinct differences

| Cases | Id | Where | Kind |
| ---: | --- | --- | --- |
| 1 | `59f5f378` | `status` | 200→404 |
| 1 | `4788b919` | `body $.number` | missing key |

## Failing cases

### gitlab-merge-request-success

Arguments: `GET '/web/gitlab/projects/e2000000-0000-4000-8000-000000000042/prs/42?factoryProjectId=a1000000-0000-4000-8000-000000000001'`

at status (200→404)

status:

```diff
expected 200, got 404
```

at body $.number (missing key)

body:

```diff
- {"number":42,"title":"Synthetic merge request","url":"http://gitlab.invalid/acme-gl/alpha/-/merge_requests/42","author":"synthetic-author","assignees":["synthetic-assignee"],"requestedReviewers":["synthetic-reviewer"],"baseBranch":"main","headBranch":"feature/synthetic","createdAt":"2026-01-02T03:04:05.000Z","updatedAt":"2026-01-03T04:05:06.000Z","description":"Synthetic merge request description."}
+ {"error":"project_repository_not_found"}
```
