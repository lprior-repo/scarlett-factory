# Suspend, resume and restart contract

## Listing and resume

`owner::suspensions` lists the live `ask` steps of a run with their payload (rendered step config). All pages are read in one repeatable-read, read-only transaction, so the list is one consistent snapshot. It fails when the run holds more than 4096 waiting steps; `owner::suspension_listing` returns the items found with `complete: false` instead. Asks hidden because an execution cancel is queued are not listed.

`owner::resume` and `owner::resume_only` queue any safe JSON as the step output, under the run row lock. Verdicts:

- `Accepted`: the answer was queued.
- `Duplicate`: the same data again. `Conflict`: different data, the first answer wins.
- `Stale`: wrong execution.
- `NotSuspended`: the step is not a live ask, is already superseded, or an execution cancel was accepted for it. This agrees with the listing.
- `Missing`: unknown run or other project.
- `Ended(status)`: the run has finished.
- `Ambiguous(n)`: `resume_only` found several suspensions.
- `Truncated`: `resume_only` could not read every waiting step, so it cannot tell whether the ask is the only one.

Oversize or unsafe data is an error.

## Restart

`owner::restart` resolves the in-flight steps of an interrupted run, and only that run, with the owner's expiry rule. Settled steps are never re-run. Repeating converges to `Idle`. Verdicts:

- `Missing`; `Settled(status)` for finished runs (nothing changes).
- `Owned`: the shard lease is live or a worker claim is live.
- `AwaitingTakeover(steps)`: the shard lease has lapsed but these steps still hold a local lease of the dead owner. Only a new owner taking the shard resolves them; nothing is changed.
- `Idle`: nothing is in flight.
- `Resumed { requeued, failed }`: `failed` holds steps recorded as `worker_lost` or `workspace_lost`.
- `Interrupted { requeued, failed, stopped }`: some steps were recorded as cancelled, killed or uncertain; `stopped` names each with its `Stop` class. They are never reported as failed. Callers of restart must handle `Interrupted`, because a retry may not report the stopped steps again.
- `Uncertain { requeued, failed, stopped, completed, unresolved }`: some steps completed or stayed unresolved during the resolve, so the outcome of those steps must be checked.

## Rejected messages

A message sent to a run that the owner cannot decode is consumed and recorded as a rejection instead of halting the run. The rejection is written in the same fenced transaction that marks the message applied, so a stale owner writes nothing and a crash leaves neither or both. One message yields one rejection.

- `unknown_key`: a key the owner does not understand, including keys sent through `send` with no `external:` prefix.
- `malformed`: a known key of the current execution whose body is invalid.
- `stale`: a control or cancel message for an earlier execution. A stale recheck is consumed without a record.

At most 100 rejections are kept per run; further ones are counted. `owner::inspect` lists them under `rejections` and the number not kept under `rejections_dropped`. Keys that look like credentials are shown as `[redacted]`. A corrupt key the owner itself wrote (`step:`, `scope:`, `child:`, `restart:`, `control:`) still halts the run.
