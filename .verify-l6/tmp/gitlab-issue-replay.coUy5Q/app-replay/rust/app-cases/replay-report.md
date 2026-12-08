# App replay

Build: `/tmp/gitlab-issue-replay.coUy5Q/run-native`

Passed: 1/9

Fallback rate: 0.0% (0/9 cases answered by the original)

## Distinct differences

| Cases | Id | Where | Kind |
| ---: | --- | --- | --- |
| 6 | `7b3d207e` | `body $.error` | value |
| 3 | `ea00de59` | `status` | 400→404 |
| 2 | `59f5f378` | `status` | 200→404 |
| 1 | `8e66a14e` | `body $.id` | missing key |

## Failing cases

### issue-head-positive-canonical

Arguments: `HEAD '/web/gitlab/issues/gitlab-issue%3AeyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQzOTczIiwicHJvamVjdElkIjoiNzQwIiwiaXNzdWVJaWQiOjE3LCJjdXN0b20iOnRydWV9?factoryProjectId=ea100000-0000-4000-8000-000000000001'`

at status (200→404)

status:

```diff
expected 200, got 404
```

### issue-invalid-utf8-percent-encoding

Arguments: `GET '/web/gitlab/issues/gitlab-issue%FF?factoryProjectId=ea100000-0000-4000-8000-000000000001'`

at status (400→404)

status:

```diff
expected 400, got 404
```

at body $.error, char 0: expected "⟨i⟩nvalid_gitlab_is…", got "⟨f⟩actory_project_n…"

body:

```diff
- {"error":"invalid_gitlab_issue_id"}
+ {"error":"factory_project_not_found"}
```

### issue-malformed-percent-encoding

Arguments: `GET '/web/gitlab/issues/gitlab-issue%ZZ?factoryProjectId=ea100000-0000-4000-8000-000000000001'`

at status (400→404)

status:

```diff
expected 400, got 404
```

at body $.error, char 0: expected "⟨i⟩nvalid_gitlab_is…", got "⟨f⟩actory_project_n…"

body:

```diff
- {"error":"invalid_gitlab_issue_id"}
+ {"error":"factory_project_not_found"}
```

### issue-mixed-percent-encoding

Arguments: `GET '/web/gitlab/issues/gitlab-issue%FFx%20?factoryProjectId=ea100000-0000-4000-8000-000000000001'`

at status (400→404)

status:

```diff
expected 400, got 404
```

at body $.error, char 0: expected "⟨i⟩nvalid_gitlab_is…", got "⟨f⟩actory_project_n…"

body:

```diff
- {"error":"invalid_gitlab_issue_id"}
+ {"error":"factory_project_not_found"}
```

### issue-positive-canonical-opaque-extension

Arguments: `GET '/web/gitlab/issues/gitlab-issue%3AeyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQzOTczIiwicHJvamVjdElkIjoiNzQwIiwiaXNzdWVJaWQiOjE3LCJjdXN0b20iOnRydWV9?factoryProjectId=ea100000-0000-4000-8000-000000000001'`

at status (200→404)

status:

```diff
expected 200, got 404
```

at body $.id (missing key)

body:

```diff
- {"id":"17","identifier":"omp/fixture#17","title":"Synthetic fixture issue","url":"http://gitlab.example/omp/fixture/-/issues/17","author":"Fixture Author","authorUsername":"fixture-author","state":"opened","stateType":"unstarted","priority":"2","assignee":"Fixture Assignee","assignees":["Fixture Assignee"],"source":"omp/fixture","labels":["parity"],"labelColors":{"parity":"#123456"},"commentCount":2,"createdAt":"2026-01-02T03:04:05.000Z","updatedAt":"2026-01-03T04:05:06.000Z","description":"A read-only local fixture.","comments":[{"author":"Fixture Commenter","body":"Synthetic note","createdAt":"2026-01-04T05:06:07.000Z"}]}
+ {"error":"factory_project_not_found"}
```

### issue-source-not-selected

Arguments: `GET '/web/gitlab/issues/gitlab-issue%3AeyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQzOTczIiwicHJvamVjdElkIjoiNzQxIiwiaXNzdWVJaWQiOjE3fQ?factoryProjectId=ea100000-0000-4000-8000-000000000001'`

at body $.error, char 0: expected "⟨g⟩itlab_issue_not_…", got "⟨f⟩actory_project_n…"

body:

```diff
- {"error":"gitlab_issue_not_routed"}
+ {"error":"factory_project_not_found"}
```

### issue-source-selected-but-unbound

Arguments: `GET '/web/gitlab/issues/gitlab-issue%3AeyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQzOTczIiwicHJvamVjdElkIjoiNzQwIiwiaXNzdWVJaWQiOjE3LCJjdXN0b20iOnRydWV9?factoryProjectId=ea100000-0000-4000-8000-000000000002'`

at body $.error, char 0: expected "⟨g⟩itlab_issue_not_…", got "⟨f⟩actory_project_n…"

body:

```diff
- {"error":"gitlab_issue_not_routed"}
+ {"error":"factory_project_not_found"}
```

### issue-upstream-404

Arguments: `GET '/web/gitlab/issues/gitlab-issue%3AeyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQzOTczIiwicHJvamVjdElkIjoiNzQwIiwiaXNzdWVJaWQiOjE4fQ?factoryProjectId=ea100000-0000-4000-8000-000000000001'`

at body $.error, char 0: expected "⟨g⟩itlab_issue_not_…", got "⟨f⟩actory_project_n…"

body:

```diff
- {"error":"gitlab_issue_not_found"}
+ {"error":"factory_project_not_found"}
```
