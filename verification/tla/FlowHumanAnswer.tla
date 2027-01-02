---- MODULE FlowHumanAnswer ----
EXTENDS Naturals

\* One run, one reused question firing. Fault selects a single broken guard.
CONSTANT Fault
Bodies == {"yes", "no"}
Bits == 0..1
VARIABLE s
vars == <<s>>

Init == s = [execution |-> 0, attempt |-> 0, epoch |-> 0,
             due |-> FALSE, rootQueued |-> FALSE, row |-> "empty",
             first |-> "empty", readEpoch |-> 2, applied |-> "empty",
             writes |-> 0, error |-> "none", progress |-> 0]

\* A passive monitor recognizes an ordered witness; it never enables a step.
Advance(n) == IF s.progress = n THEN n + 1 ELSE s.progress
Waiting == s.row = "empty"

\* Atomic run/step transaction. Duplicate success is not a second write.
Answer(e, a, b, scoped, lost) ==
    LET current == scoped /\ e = s.execution /\ a = s.attempt
        allowed == scoped /\ (e = s.execution \/ (Fault = "execution" /\ e < s.execution))
                          /\ (a = s.attempt \/ (Fault = "attempt" /\ a < s.attempt))
        insert == allowed /\ Waiting /\ (~s.due \/ Fault = "timeout")
                   /\ (~s.rootQueued \/ Fault = "cancel")
        duplicate == allowed /\ s.row \in Bodies
                     /\ (s.row = b \/ Fault = "conflict")
        write == insert \/ (duplicate /\ Fault = "retry")
        success == insert \/ duplicate
        expected == current /\ ((Waiting /\ ~s.due /\ ~s.rootQueued) \/ s.first = b)
        err == CASE success = expected -> "none"
                 [] ~current -> "scope"
                 [] ~Waiting -> "conflict"
                 [] s.rootQueued -> "cancel"
                 [] OTHER -> "timeout"
        mark == CASE insert /\ lost -> Advance(0)
                  [] duplicate /\ ~lost -> Advance(4)
                  [] current /\ s.row \in Bodies /\ s.row # b /\ ~success -> Advance(5)
                  [] scoped /\ e < s.execution /\ a = s.attempt /\ Waiting -> Advance(6)
                  [] current /\ Waiting /\ s.due /\ ~s.rootQueued -> Advance(7)
                  [] scoped /\ e = s.execution /\ a < s.attempt /\ Waiting -> Advance(8)
                  [] current /\ Waiting /\ ~s.due /\ s.rootQueued -> Advance(9)
                  [] OTHER -> s.progress
    IN s' = [s EXCEPT !.row = IF write THEN b ELSE @,
                     !.writes = IF write THEN @ + 1 ELSE @,
                     !.first = IF write /\ Waiting THEN b ELSE @,
                     !.error = err, !.progress = mark]

Deadline == /\ Waiting /\ ~s.due
            /\ s' = [s EXCEPT !.due = TRUE]
QueueRoot == /\ Waiting /\ ~s.rootQueued
             /\ s' = [s EXCEPT !.rootQueued = TRUE]
Resolve == /\ Waiting /\ (s.due \/ s.rootQueued)
           /\ s' = [s EXCEPT !.row = IF s.rootQueued THEN "cancel" ELSE "timeout"]

\* Owner reads durable outcome, then may lose its lease before saving.
Read == /\ ~Waiting /\ s.applied = "empty" /\ s.readEpoch = 2
        /\ s' = [s EXCEPT !.readEpoch = s.epoch]
Handoff == /\ s.epoch = 0
           /\ s' = [s EXCEPT !.epoch = 1,
                     !.progress = IF s.readEpoch = 0 THEN Advance(1) ELSE @]
Save ==
    /\ s.readEpoch # 2
    /\ LET fresh == s.readEpoch = s.epoch
           commit == fresh \/ Fault = "lease"
       IN s' = [s EXCEPT !.readEpoch = 2,
                !.applied = IF commit THEN s.row ELSE @,
                !.error = IF commit /\ ~fresh THEN "lease" ELSE "none",
                !.progress = IF fresh THEN Advance(3) ELSE Advance(2)]

\* Move the projection only after draining the old key. No key is reused.
Reopen(restart) ==
    /\ IF restart THEN s.execution = 0 /\ s.applied \in Bodies
                  ELSE s.attempt = 0 /\ s.applied = "timeout"
    /\ s' = [s EXCEPT !.execution = IF restart THEN 1 ELSE @,
             !.attempt = IF restart THEN 0 ELSE 1,
             !.row = "empty", !.first = "empty", !.writes = 0,
             !.applied = "empty", !.due = FALSE, !.rootQueued = FALSE]

Next == \/ \E e, a \in Bits, b \in Bodies, scoped, lost \in BOOLEAN : Answer(e,a,b,scoped,lost)
        \/ Deadline \/ QueueRoot \/ Resolve \/ Read \/ Handoff \/ Save
        \/ Reopen(TRUE) \/ Reopen(FALSE)
Spec == Init /\ [][Next]_vars

Outcomes == Bodies \cup {"empty", "timeout", "cancel"}
TypeOK == s \in [execution : Bits, attempt : Bits, epoch : Bits,
                due : BOOLEAN, rootQueued : BOOLEAN, row : Outcomes,
                first : Bodies \cup {"empty"}, readEpoch : 0..2, applied : Outcomes,
                writes : 0..2, error : {"none", "scope", "conflict", "timeout", "cancel", "lease"},
                progress : 0..10]
Scoped == s.error # "scope"
ConflictRejected == s.error # "conflict"
CancelFenced == s.error # "cancel"
TimeoutFenced == s.error # "timeout"
OwnerFenced == s.error # "lease"
Once == /\ s.writes <= 1
        /\ (s.writes = 1) <=> (s.row \in Bodies)
        /\ s.row \in Bodies => s.row = s.first /\ ~s.due /\ ~s.rootQueued
        /\ s.applied # "empty" => s.applied = s.row
        /\ s.row = "cancel" => s.rootQueued
        /\ s.row = "timeout" => s.due
Safety == TypeOK /\ Scoped /\ ConflictRejected /\ CancelFenced /\ TimeoutFenced /\ OwnerFenced /\ Once
CoverageNotReached == s.progress # 10
====
