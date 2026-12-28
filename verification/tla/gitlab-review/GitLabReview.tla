---- MODULE GitLabReview ----
\* Bounded model of one GitLab group-review writer publishing a verdict note.
\* See README.md in this directory for the Rust mapping and the bounds.
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS MaxHead, MaxBase, StaleRead

ASSUME
    /\ MaxHead >= 1
    /\ MaxBase >= 1
    /\ StaleRead \in BOOLEAN

Heads == 1..MaxHead
Bases == 1..MaxBase
Revs == Heads \X Bases
NoteIds == {"a", "b"}
NoNote == [h |-> 0, b |-> 0]
Notes == {[h |-> hh, b |-> bb] : hh \in Heads, bb \in Bases}
Phases == {"idle", "plan", "issue", "recheck", "readback"}
Kinds == {"none", "created", "updated", "lost", "fenced", "current"}

\* A note is a rendered verdict bound to one (head, base) revision pair.
Note(h, b) == [h |-> h, b |-> b]

VARIABLES head, base, phase, snapH, snapB, target, slotA, slotB,
          verified, lastKind

Live == Note(head, base)
Snap == Note(snapH, snapB)
NoteId == IF slotA = NoNote THEN "b" ELSE "a"

vars == <<head, base, phase, snapH, snapB, target, slotA, slotB,
          verified, lastKind>>

NumNotes == (IF slotA = NoNote THEN 0 ELSE 1) + (IF slotB = NoNote THEN 0 ELSE 1)
HasNote == NumNotes > 0
Matches == \/ (slotA = Snap /\ slotB = NoNote)
           \/ (slotB = Snap /\ slotA = NoNote)

Init ==
    /\ head = 1
    /\ base = 1
    /\ phase = "plan"
    /\ snapH = 1
    /\ snapB = 1
    /\ target = "a"
    /\ slotA = NoNote
    /\ slotB = NoNote
    /\ verified = NoNote
    /\ lastKind = "none"

\* A head push supersedes the round in progress.
Push ==
    /\ head' \in Heads
    /\ head' # head
    /\ phase' = "plan"
    /\ snapH' = head'
    /\ snapB' = base
    /\ verified' = NoNote
    /\ UNCHANGED <<base, target, slotA, slotB, lastKind>>

\* A base move (target branch rebased) is the same hazard for a verdict bound
\* to a base: the write's recheck sees base # snapB and is fenced.
BaseMove ==
    /\ base' \in Bases
    /\ base' # base
    /\ phase' = "plan"
    /\ snapH' = head
    /\ snapB' = base'
    /\ verified' = NoNote
    /\ UNCHANGED <<head, target, slotA, slotB, lastKind>>

\* Planning reads the MR revision and the existing verdict note. The read is
\* truthful unless StaleRead, in which case the scanned revision or the
\* observed note (its id and its bound pair) may predate a concurrent write.
\* The pair may be stale, but whether a note exists at all is not modelled as
\* flapping: publish() always decides create-vs-update from a fresh verdict()
\* read, and `verdict()` refuses a second verdict note outright, so a stale
\* list that lost an existing note is a loud abort rather than a second note.
Staleness ==
    /\ StaleRead
    /\ snapH' \in Heads
    /\ snapB' \in Bases
    /\ target' \in IF HasNote THEN NoteIds ELSE {"create"}

Plan ==
    /\ phase = "plan"
    /\ \/ /\ snapH' = head
          /\ snapB' = base
          /\ target' = (IF HasNote THEN NoteId ELSE "create")
       \/ Staleness
    /\ phase' = "issue"
    /\ UNCHANGED <<head, base, slotA, slotB, verified, lastKind>>

\* The write. A create lands in the one free id; an update replaces the single
\* existing note in place, or is lost - the ambiguous outcome that forces a
\* retry. An update never lands in a free id, because publish() writes to the
\* id `verdict()` returned for the note it is replacing. Landing and lost
\* updates are disjuncts of this ONE action, so WF over Issue (see Fairness)
\* cannot exclude the lost disjunct repeating forever. GitLabReviewSettling
\* splits them and needs strong fairness on the landing write to claim
\* convergence.
Issue ==
    /\ phase = "issue"
    /\ phase' = "recheck"
    /\ verified' = NoNote
    /\ \/ /\ lastKind' = "created"
          /\ IF HasNote THEN UNCHANGED <<slotA, slotB>>
             ELSE \/ /\ slotA' = Snap /\ UNCHANGED slotB
                  \/ /\ slotB' = Snap /\ UNCHANGED slotA
       \/ /\ HasNote /\ lastKind' = "updated"
          /\ IF slotA = NoNote
             THEN /\ slotB' = Snap /\ UNCHANGED slotA
             ELSE /\ slotA' = Snap /\ UNCHANGED slotB
       \/ /\ HasNote /\ lastKind' = "lost" /\ UNCHANGED <<slotA, slotB>>
    /\ UNCHANGED <<head, base, snapH, snapB, target>>

\* Re-reading the MR fences a moved revision: `revision()` requires the live
\* head and base to equal the planned ones, so a moved MR cannot verify, and an
\* unmoved MR always can - the fence branch is guarded, not a free loop.
Recheck ==
    /\ phase = "recheck"
    /\ \/ /\ head = snapH /\ base = snapB
          /\ phase' = "readback"
          /\ lastKind' = lastKind
       \/ /\ head # snapH \/ base # snapB
          /\ phase' = "plan"
          /\ lastKind' = "fenced"
    /\ UNCHANGED <<head, base, snapH, snapB, target, slotA, slotB, verified>>

\* Check on readback: exactly one note must render the planned pair. A stale
\* list read that misses a matching note only costs a redundant retry.
Readback ==
    /\ phase = "readback"
    /\ \/ /\ Matches
          /\ verified' = Snap
          /\ phase' = "idle"
          /\ lastKind' = "current"
       \/ /\ Matches
          /\ StaleRead
          /\ verified' = NoNote
          /\ phase' = "plan"
          /\ lastKind' = "fenced"
       \/ /\ ~Matches
          /\ verified' = NoNote
          /\ phase' = "plan"
          /\ lastKind' = "fenced"
    /\ UNCHANGED <<head, base, snapH, snapB, target, slotA, slotB>>

\* The 90s worker tick: a finished pass starts a fresh one. The confirmed
\* note is re-derived by readback, so the confirm is cleared here, and `idle`
\* is a live state rather than a deadlock.
Tick ==
    /\ phase = "idle"
    /\ phase' = "plan"
    /\ snapH' = head
    /\ snapB' = base
    /\ verified' = NoNote
    /\ UNCHANGED <<head, base, target, slotA, slotB, lastKind>>

Next == Push \/ BaseMove \/ Plan \/ Issue \/ Recheck \/ Readback \/ Tick
PublishOnly == Plan \/ Issue \/ Recheck \/ Readback \/ Tick

Fairness ==
    /\ WF_vars(Plan)
    /\ WF_vars(Issue)
    /\ WF_vars(Recheck)
    /\ WF_vars(Readback)

\* Spec: the real system. The MR may be pushed or rebased at any moment.
Spec == Init /\ [][Next]_vars /\ Fairness

\* StableSpec: the MR stops moving. Convergence is only claimed here, because
\* a writer racing an unbounded push stream is expected to keep being fenced.
StableSpec == Init /\ [][PublishOnly]_vars /\ Fairness

\* Safety: one writer means at most one verdict note per MR, and a note is
\* always a rendered verdict bound to a real revision pair.
TypeOK ==
    /\ head \in Heads
    /\ base \in Bases
    /\ phase \in Phases
    /\ snapH \in Heads
    /\ snapB \in Bases
    /\ target \in NoteIds \cup {"create"}
    /\ lastKind \in Kinds
    /\ slotA \in Notes \cup {NoNote}
    /\ slotB \in Notes \cup {NoNote}
    /\ verified \in Notes \cup {NoNote}
    /\ NumNotes <= 1

\* The only note present is the one the writer confirmed by readback.
AgreedNoteWhenIdle == phase # "idle" \/ HasNote = (verified # NoNote)

\* Every confirm leaves the note rendering exactly the verified pair.
VerifiedRendersLive ==
    verified = NoNote \/ verified = Note(head, base)

\* No confirm can outlive the readback check for the same planned pair.
NoConfirmWithoutReadback ==
    verified = NoNote
    \/ \/ (slotA = verified /\ slotB = NoNote)
       \/ (slotB = verified /\ slotA = NoNote)

\* Under a stable head and truthful reads the writer converges: it reaches
\* idle with a verdict note rendered for the live revision pair. A moving MR is
\* not claimed: the writer is correctly fenced instead. Checked against
\* StableSpec only.
Converges == <>(phase = "idle" /\ verified = Live)

\* A lost update (the ambiguous outcome) is always followed by recovery.
RetryResolves == (lastKind = "lost") ~> (lastKind = "current")

====
