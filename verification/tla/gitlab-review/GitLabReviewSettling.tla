---- MODULE GitLabReviewSettling ----
\* Environmental- and write-service-assumption layer over GitLabReview.
\*
\* WHY THIS MODULE EXISTS
\* GitLabReview.cfg bounds the head/base *value sets* but bounds neither the
\* number of moves nor the number of stale reads, so its Converges and
\* RetryResolves failures are real: the writer can be fenced indefinitely.
\* Rather than delete those failures, this module states the environmental
\* assumptions that make the protocol's convergence claim true, and makes each
\* one an explicit, finite budget or fairness assumption:
\*
\*   MaxMoves  the MR is pushed/rebased at most this many times, then settles.
\*   MaxStale  at most this many reads are stale, then reads are truthful.
\*             This budget covers BOTH stale reads: the planning read and the
\*             readback list read. An earlier draft bounded only planning,
\*             which was unsound - Readback could then spin on its stale
\*             branch forever without spending anything (TLC found it).
\*   SF on the landing note write: a write the writer is ready to issue and
\*             that can land eventually lands. This is a WRITE-SERVICE
\*             assumption, not a protocol guarantee. GitLabReview.Issue is one
\*             action with created/updated/lost disjuncts, so WF over it cannot
\*             exclude the "lost" disjunct repeating forever (see the
\*             comment above Issue). Splitting the landing write into its own
\*             action is necessary but not sufficient: IssueLanded is enabled
\*             only in the phase = "issue" states of a cycle, so WF over it
\*             is vacuous on an IssueLost -> RecheckS -> ReadbackFresh ->
\*             PlanFresh -> IssueLost cycle (TLC found exactly that, back to
\*             the IssueLost state). Strong fairness (enabled infinitely
\*             often, taken infinitely often) is what states the assumption.
\*             A "lost" write is an environmental fault here.
\*
\* The base protocol actions are restated only to split Issue and to attach the
\* stale budget to Readback; every guard and update matches GitLabReview, and
\* the base safety invariants are rechecked verbatim in the config. No safety
\* claim is weakened and no failing result is removed.
EXTENDS GitLabReview, Naturals

CONSTANTS MaxMoves, MaxStale

ASSUME
    /\ MaxMoves \in Nat
    /\ MaxStale \in Nat

VARIABLES movesLeft, staleLeft

svars == <<vars, movesLeft, staleLeft>>

\* Planning read, truthful branch: always available, spends no budget.
PlanFresh ==
    /\ phase = "plan"
    /\ snapH' = head
    /\ snapB' = base
    /\ target' = (IF HasNote THEN NoteId ELSE "create")
    /\ UNCHANGED <<head, base, slotA, slotB, verified, lastKind,
                  movesLeft, staleLeft>>
    /\ phase' = "issue"

\* Planning read, stale branch: bounded, spends the stale-read budget.
PlanStale ==
    /\ phase = "plan"
    /\ Staleness
    /\ staleLeft > 0
    /\ staleLeft' = staleLeft - 1
    /\ phase' = "issue"
    /\ UNCHANGED <<head, base, slotA, slotB, verified, lastKind, movesLeft>>

\* The create write. Lands in the one free id.
IssueCreated ==
    /\ phase = "issue"
    /\ ~HasNote
    /\ phase' = "recheck"
    /\ verified' = NoNote
    /\ lastKind' = "created"
    /\ \/ /\ slotA' = Snap /\ UNCHANGED slotB
       \/ /\ slotB' = Snap /\ UNCHANGED slotA
    /\ UNCHANGED <<head, base, snapH, snapB, target, movesLeft, staleLeft>>

\* The update write that lands. Its own action, so fairness can require it.
IssueLanded ==
    /\ phase = "issue"
    /\ HasNote
    /\ phase' = "recheck"
    /\ verified' = NoNote
    /\ lastKind' = "updated"
    /\ IF slotA = NoNote
       THEN /\ slotB' = Snap /\ UNCHANGED slotA
       ELSE /\ slotA' = Snap /\ UNCHANGED slotB
    /\ UNCHANGED <<head, base, snapH, snapB, target, movesLeft, staleLeft>>

\* The ambiguous outcome: the update is lost. Deliberately NOT fair - a lost
\* write may happen any number of times, but it cannot happen forever instead of
\* a landing write, because IssueLanded carries its own fairness.
IssueLost ==
    /\ phase = "issue"
    /\ HasNote
    /\ phase' = "recheck"
    /\ verified' = NoNote
    /\ lastKind' = "lost"
    /\ UNCHANGED <<head, base, snapH, snapB, target, slotA, slotB,
                  movesLeft, staleLeft>>

RecheckS ==
    /\ Recheck
    /\ UNCHANGED <<movesLeft, staleLeft>>

\* Readback with truthful reads: confirm, or fail the check on a real mismatch.
\* The stale-list retry branch moves to ReadbackStale so it can be budgeted.
ReadbackFresh ==
    /\ phase = "readback"
    /\ \/ /\ Matches
          /\ verified' = Snap
          /\ phase' = "idle"
          /\ lastKind' = "current"
       \/ /\ ~Matches
          /\ verified' = NoNote
          /\ phase' = "plan"
          /\ lastKind' = "fenced"
    /\ UNCHANGED <<head, base, snapH, snapB, target, slotA, slotB,
                  movesLeft, staleLeft>>

\* Readback whose list read was stale enough to miss a matching note.
ReadbackStale ==
    /\ phase = "readback"
    /\ Matches
    /\ StaleRead
    /\ staleLeft > 0
    /\ staleLeft' = staleLeft - 1
    /\ verified' = NoNote
    /\ phase' = "plan"
    /\ lastKind' = "fenced"
    /\ UNCHANGED <<head, base, snapH, snapB, target, slotA, slotB, movesLeft>>

TickS ==
    /\ Tick
    /\ UNCHANGED <<movesLeft, staleLeft>>

\* A push or rebase spends the movement budget; at zero the MR stops moving.
MoveBounded ==
    /\ movesLeft > 0
    /\ (Push \/ BaseMove)
    /\ movesLeft' = movesLeft - 1
    /\ UNCHANGED staleLeft

NextSettling ==
    \/ PlanFresh \/ PlanStale
    \/ IssueCreated \/ IssueLanded \/ IssueLost
    \/ RecheckS \/ ReadbackFresh \/ ReadbackStale \/ TickS
    \/ MoveBounded

SettlingInit ==
    /\ Init
    /\ movesLeft = MaxMoves
    /\ staleLeft = MaxStale

\* Fairness: the writer's protocol steps are fair, and the landing write is
\* strongly fair (the write-service assumption - see the header: WF is
\* vacuous on the IssueLost cycle because IssueLanded is enabled only
\* intermittently). The environment's stale-read, move and lost-write actions
\* get NO fairness - a stale read or a lost write is allowed to happen, and
\* allowed to be skipped, but the budget bounds how often it can happen, so it
\* cannot starve the writer on its own.
SettlingFairness ==
    /\ WF_svars(PlanFresh)
    /\ WF_svars(IssueCreated)
    /\ SF_svars(IssueLanded)
    /\ WF_svars(RecheckS)
    /\ WF_svars(ReadbackFresh)
    /\ WF_svars(TickS)

SettlingSpec ==
    /\ SettlingInit
    /\ [][NextSettling]_svars
    /\ SettlingFairness

SettlingTypeOK ==
    /\ TypeOK
    /\ movesLeft \in 0..MaxMoves
    /\ staleLeft \in 0..MaxStale

====
