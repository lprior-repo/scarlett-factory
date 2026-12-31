# GitLab review coverage

The native Rust worker (`crates/scarlett-server/src/gitlab_group_review/`)
reviews open merge requests in one GitLab.com group from inside the service
process. It uses direct HTTPS API calls only — no Python, `glab`, or script —
and publishes one informational note per MR. It never calls merge, approve, or
approval APIs.

## Configure

Set these in the service process environment, then restart:

```sh
SCARLETT_GITLAB_GROUP_REVIEW_TOKEN=<dedicated-token>
SCARLETT_GITLAB_GROUP_REVIEW_ENABLED=true
SCARLETT_GITLAB_GROUP_REVIEW_GROUP=<group-or-subgroup-path>
SCARLETT_GITLAB_GROUP_REVIEW_AUTHOR_ID=<numeric-user-id>
SCARLETT_GITLAB_GROUP_REVIEW_STATE_DIR=/var/lib/scarlett/group-review
```

- `SCARLETT_GITLAB_GROUP_REVIEW_TOKEN` takes precedence. Only if it is unset
  or empty does the worker fall back to `GITLAB_ACCESS_TOKEN`. The token is
  trimmed, must be nonempty printable ASCII, is sent as a sensitive
  `private-token` header, and is never included in error messages or logs.
  Prefer the dedicated token so the general GitLab credential is not needed
  for review publication.
- The token must read the group, its subgroups, and every project in scope,
  and must be able to create or update notes. `SCARLETT_GITLAB_GROUP_REVIEW_AUTHOR_ID`
  must be that token's own numeric GitLab user id; the worker authenticates
  against `/user` before each pass and fails the pass on a mismatch.
- `SCARLETT_GITLAB_GROUP_REVIEW_ENABLED` accepts only `1`/`true` (enable) or
  `0`/`false`/unset (disable); any other value aborts startup. The other
  settings are required when enabled. The worker is also disabled when
  `SCARLETT_OFFLINE` is `1`/`true` or `SCARLETT_DEPLOYMENT_ID` is set.
- The enable/group/author/state settings are read from the process
  environment only. The token also sees `.env`-loaded launch values.
- The state directory must be an absolute directory owned by the service
  user, with no group/other permissions; the worker creates it `0700` and
  its `lock` file `0600` if needed. It holds only `lock` and the model
  reply cache under `chunks/` — there is no persisted cursor or report.

## Model endpoint

Model calls are hardcoded to `http://127.0.0.1:11400/v1/chat/completions`.
`SCARLETT_ROUTER_LISTEN` / `SCARLETT_ROUTER_LOCAL` do not configure this
worker. The local server must accept the OpenAI-style request, return one
`stop` choice, and report a real model name (not `local` or `auto`). Diff
text is sent to that loopback endpoint only; do not enable the worker
unless it is trusted with every repository in the group.

## One pass

A pass runs every 90 seconds (skipping missed ticks, pausing while the
dispatch pause file holds), with a 2-hour pass cap. A non-blocking lock on
`state/lock` admits one pass at a time; a contended pass logs and returns
with zero counts. Authenticate and inventory are retried up to 3 times
(250 ms, then 500 ms). Inventory is `GET /groups/:group/merge_requests`
with `scope=all`, `state=opened`, ascending by creation: pages of 100, at
most 100 pages (10,000 MRs), 120 s per request, 8 MiB per JSON response.

For each MR, in order:

1. Re-read the MR and require: `opened`, matching project/iid, the
   inventory head in both `sha` and `diff_refs.head_sha`, a valid base SHA,
   a numeric `changes_count`, and a `web_url` under
   `https://gitlab.com/<group>/.../-/merge_requests/<iid>`.
2. If the publisher's existing `<!-- scarlett-review -->` note already
   matches the head (and recorded base, when present), count it `current`
   and stop.
3. Fetch the raw diff (12 MiB cap), re-read the MR, and require base and
   change count unchanged.
4. Validate and chunk the diff: 1–1000 files, at most 500,000 lines, at
   most 512 batches, each fragment/batch at most 48,000 bytes, paths at
   most 4,096 bytes, exact hunk counts, no duplicate paths, no NULs.
   Binary files are counted, not inspected.
5. Review batches with at most 4 concurrent model calls (600 s timeout
   each; request at most 512 KiB, reply at most 256 KiB). Replies are
   cached by request SHA-256 under `chunks/` and re-validated on a hit.
   At most 5 findings per MR; each finding must name a supplied file and
   give `evidence`/`impact` of 8–600 characters.
6. Publish (create or update the publisher's single marked note, body at
   most 15,000 bytes), then re-read the MR and the notes and require the
   written note id, head, base, and exact body. A push racing publication
   fails this check and is retried.

The note says `approved` only when there are no findings and no binary
changes, otherwise `changes requested`. Findings that do not fit are
omitted with a trailer.

## Retry, backoff, and results

Each MR attempt is capped at 600 s and retried up to 3 times (250 ms,
then 500 ms) on any error, including validation failures. A final failure
is counted `failed` and the MR is deferred in memory for 15 minutes for
that head; a new head or expiry clears the deferral. At most 4,096
deferrals are retained, and they are lost on restart. `ready` MRs that
fail are retried on later passes after the cause is fixed; an idle pass
with no visible MRs proves no coverage.

Pass results are logged as `current`, `published`, `deferred`, and
`failed` counts. Per-MR failures, pass errors, and pass timeouts are
logged as warnings (retries at debug level); model replies are logged
with model name and cache hit. The token and diff contents are not logged.

## Limitations

Static, chunked analysis only: no tests run, binary contents are not
inspected, and chunk boundaries can hide interactions. GitLab notes have
no atomic revision guard, so a simultaneous push can race publication;
the post-write re-read detects it and a later pass reconciles. Duplicate
or malformed publisher notes fail closed and need operator attention.
Keep the state directory private and watch its disk use.
