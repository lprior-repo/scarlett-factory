---- MODULE FlowExecutionCancel ----
EXTENDS Integers, FiniteSets, TLC

(***************************************************************************
Runtime bridge (not a Rust refinement proof):
* owner/api.rs cancel_execution checks project/run existence, then submit locks
  the running, engine-compatible row; expected_execution is checked under that
  lock. Submit atomically inserts external:cancel:E or external:control:E:ID.
  Keys below are <<namespace, execution>>; one control request ID is modeled.
* store/inbox.rs acknowledgements retain rows: applied keys still deduplicate.
* owner/wire.rs inbox decodes the key and canonical Cancel(Root) payload. The
  DecodeCancel switch represents the decoder integration, NOT an assumption
  that a successful enqueue has already cancelled the workflow.
* Read/Commit split owner processing from durable save. store/turn.rs validates
  the shard lease and execution before committing. Crash leaves a stale local
  read; Reclaim changes the lease epoch. A stale save cannot acknowledge input.
* store/turn.rs enqueue_restarts rejects unapplied inbox; restart and finish
  serialize with submit on the run row. Restart increments execution, retaining
  dedupe rows. Finish abstracts graph settlement, not immediate cancellation.

Bounds: one run/project, one control ID, two namespaces, MaxExecution+1
executions, MaxEpoch+1 lease epochs, one buffered owner message. Requests may
carry -1 or a future execution. No retention/GC, graph/step semantics, payload
corruption, SQL failures, version upgrades, missing/wrong project are modeled.
Engine compatibility and correct scope are preconditions. SQL transactions and
row locks are assumed atomic; precommit crashes stutter, lost replies allow
retry. Owner read order is overapproximated (any pending message). No fairness
or liveness claim. Explicit Idle permits quiescence; deadlock checking is on.
No state/action constraints, symmetry or VIEW reductions.
***************************************************************************)
CONSTANTS MaxExecution, MaxEpoch, EnforceExecution, DecodeCancel
Executions == 0..MaxExecution
Keys == {"cancel", "control"} \X Executions
Marks == {"insert", "duplicate", "duplicate-applied", "control", "stale", "terminal", "restart",
          "crash", "reclaim", "commit", "fenced"}
VARIABLE s
vars == <<s>>
EmptyRead == [key |-> <<"cancel", 0>>, execution |-> 0, epoch |-> 0, present |-> FALSE]

Init == s = [execution |-> 0, status |-> "running", rows |-> {},
             applied |-> {}, cancelled |-> {}, epoch |-> 0, alive |-> TRUE,
             read |-> EmptyRead, history |-> {}, decodeError |-> FALSE,
             seen |-> {}]

Submit(kind, expected) ==
    LET key == <<kind, s.execution>>
        live == s.status = "running"
        matches == kind = "control" \/ ~EnforceExecution \/ expected = s.execution
        inserted == live /\ matches /\ key \notin s.rows
        mark == IF ~live THEN IF kind = "cancel" /\ expected = s.execution
                             THEN "terminal" ELSE ""
                ELSE IF ~matches THEN IF expected >= 0 /\ expected < s.execution
                                     THEN "stale" ELSE ""
                ELSE IF key \in s.rows THEN IF key \in s.applied
                                          THEN "duplicate-applied" ELSE "duplicate"
                ELSE IF kind = "control" THEN "control" ELSE "insert"
    IN s' = [s EXCEPT
        !.rows = IF inserted THEN @ \cup {key} ELSE @,
        !.history = IF inserted THEN @ \cup {
            [kind |-> kind, expected |-> expected, actual |-> s.execution,
             running |-> live]} ELSE @,
        !.seen = @ \cup (IF mark = "" THEN {} ELSE {mark})]

Read ==
    /\ s.alive /\ s.status = "running"
    /\ \E key \in s.rows \ s.applied :
        s' = [s EXCEPT !.read = [key |-> key, execution |-> s.execution,
                                epoch |-> s.epoch, present |-> TRUE]]

Commit ==
    /\ s.read.present
    /\ LET valid == s.alive /\ s.read.epoch = s.epoch
                     /\ s.read.execution = s.execution /\ s.status = "running"
           key == s.read.key
           decoded == key[2] = s.execution /\ (key[1] = "control" \/ DecodeCancel)
       IN
       IF valid /\ key \notin s.applied THEN
           IF decoded THEN
               s' = [s EXCEPT !.applied = @ \cup {key},
                     !.cancelled = @ \cup {s.execution}, !.read = EmptyRead,
                     !.seen = @ \cup {"commit"}]
           ELSE s' = [s EXCEPT !.decodeError = TRUE, !.read = EmptyRead]
       ELSE s' = [s EXCEPT !.read = EmptyRead,
                    !.seen = @ \cup (IF s.alive /\ s.read.epoch # s.epoch
                                     THEN {"fenced"} ELSE {})]

Crash ==
    /\ s.alive
    /\ s' = [s EXCEPT !.alive = FALSE, !.seen = @ \cup {"crash"}]

Reclaim ==
    /\ ~s.alive /\ s.epoch < MaxEpoch
    /\ s' = [s EXCEPT !.alive = TRUE, !.epoch = @ + 1,
              !.seen = @ \cup {"reclaim"}]

Restart ==
    /\ s.alive /\ s.status = "running"
    /\ s.execution < MaxExecution /\ s.execution \notin s.cancelled
    /\ s.rows = s.applied
    /\ s' = [s EXCEPT !.execution = @ + 1, !.seen = @ \cup {"restart"}]

Finish ==
    /\ s.alive /\ s.status = "running" /\ s.rows = s.applied
    /\ s' = [s EXCEPT !.status = IF s.execution \in s.cancelled
                                THEN "cancelled" ELSE "success"]

Idle == UNCHANGED vars
Next == \/ \E expected \in -1..(MaxExecution + 1) : Submit("cancel", expected)
        \/ Submit("control", -1)
        \/ Read \/ Commit \/ Crash \/ Reclaim \/ Restart \/ Finish \/ Idle
Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ s.execution \in Executions
    /\ s.status \in {"running", "cancelled", "success"}
    /\ s.rows \subseteq Keys /\ s.applied \subseteq Keys
    /\ s.cancelled \subseteq Executions /\ s.epoch \in 0..MaxEpoch
    /\ s.alive \in BOOLEAN /\ s.decodeError \in BOOLEAN
    /\ s.read \in [key : Keys, execution : Executions, epoch : 0..MaxEpoch, present : BOOLEAN]
    /\ s.history \subseteq [kind : {"cancel", "control"},
          expected : -1..(MaxExecution + 1), actual : Executions, running : BOOLEAN]
    /\ s.seen \subseteq Marks
NoWrongExecution == \A h \in s.history : h.kind = "cancel" => h.expected = h.actual
NoOldExecutionAccepted ==
    \A h \in s.history : h.kind = "cancel" => ~(h.expected >= 0 /\ h.expected < h.actual)
OnlyRunningAccepted == \A h \in s.history : h.running
NoLostOrInventedAck == s.applied \subseteq s.rows
NoCrossExecutionApply == \A key \in s.applied : key[2] \in s.cancelled
NoPendingAcrossRestart == \A key \in s.rows \ s.applied : key[2] = s.execution
TerminalDrained == s.status # "running" => s.rows = s.applied
CancelledHasInput == \A e \in s.cancelled : \E key \in s.applied : key[2] = e
NamespaceIndependent == \A h \in s.history : <<h.kind, h.actual>> \in s.rows
AtMostOneAccepted ==
    \A e \in Executions : Cardinality({h \in s.history : h.kind = "cancel" /\ h.actual = e}) <= 1
DecoderCompatible == ~s.decodeError

\* Expected-to-fail cover: one path must exercise ALL listed events, not merely
\* initialize a safe state. It includes processing plus stale-owner rejection.
CoverageNotReached == ~(Marks \subseteq s.seen)
====
