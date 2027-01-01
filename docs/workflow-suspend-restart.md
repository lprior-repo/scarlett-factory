# Suspend, resume and restart contract

Resume: `owner::suspensions` lists live `ask` steps of a run with their payload (rendered step config). `owner::resume` and `owner::resume_only` queue any safe JSON as the step output, under the run row lock. Verdicts: Accepted, Duplicate (same data again), Conflict (different data, first wins), Stale (wrong execution), NotSuspended, Missing (unknown run or other project), Ended(status), Ambiguous(n) when `resume_only` finds several suspensions. Oversize or unsafe data is an error.

Restart: `owner::restart` resolves in-flight steps of an interrupted run (lapsed shard lease and no live step claim) with the owner's expiry rule; settled steps are never re-run. Verdicts: Missing, Settled(status) for finished runs (nothing changes), Owned (live lease or claim), Idle, Resumed{requeued, failed}. Repeating converges to Idle.
