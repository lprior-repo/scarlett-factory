---- MODULE TurnTurnReplay ----
EXTENDS Naturals, Sequences, TLC

Kinds == {"host", "token", "route", "sibling", "compact", "terminal"}
Records == [kind : Kinds, turn : 1..2, value : 0..2]
N == 10
Slot(p) == ((p - 1) % 5) + 1
Turn(p) == ((p - 1) \div 5) + 1
Host(h, t) == [kind |-> "host", turn |-> t, value |-> h]
Engine(s, h, t) ==
  CASE s = 2 -> [kind |-> "token", turn |-> t, value |-> h]
    [] s = 3 -> [kind |-> "route", turn |-> t, value |-> 3 - h]
    [] s = 4 -> [kind |-> "sibling", turn |-> t, value |-> h]
    [] OTHER -> [kind |-> "terminal", turn |-> t, value |-> 0]

RECURSIVE Build(_, _, _, _)
Build(h1, h2, p, m) ==
  IF p = 0 THEN <<>>
  ELSE Append(Build(h1, h2, p - 1, m),
    IF p = m THEN [kind |-> "token", turn |-> Turn(p), value |-> 0]
    ELSE IF Slot(p) = 1 THEN Host(IF Turn(p) = 1 THEN h1 ELSE h2, Turn(p))
    ELSE Engine(Slot(p), IF Turn(p) = 1 THEN h1 ELSE h2, Turn(p)))

Full(h1, h2) == Build(h1, h2, N, 0)

VARIABLES h1, h2, cut, mutation, trusted, stored, replayPos, replayHosts,
          replaying, mismatch, recovered, rebuilt
vars == <<h1, h2, cut, mutation, trusted, stored, replayPos, replayHosts,
          replaying, mismatch, recovered, rebuilt>>

Init ==
  /\ h1 \in 1..2 /\ h2 \in 1..2
  /\ cut \in 0..N
  /\ mutation \in 0..cut
  /\ (mutation = 0 \/ (mutation > 0 /\ Slot(mutation) # 1))
  /\ trusted = Full(h1, h2)
  /\ stored = Build(h1, h2, cut, mutation)
  /\ replayPos = 0 /\ replayHosts = <<>>
  /\ replaying = FALSE /\ mismatch = FALSE /\ recovered = FALSE /\ rebuilt = <<>>

HostAt(xs, t) == xs[t].value
Expected(p) ==
  IF Slot(p) = 1 THEN stored[p]
  ELSE Engine(Slot(p), HostAt(replayHosts, Turn(p)), Turn(p))

BeginReplay ==
  /\ ~replaying /\ ~recovered
  /\ replaying' = TRUE /\ replayPos' = 0 /\ replayHosts' = <<>>
  /\ mismatch' = FALSE /\ rebuilt' = <<>>
  /\ UNCHANGED <<h1, h2, cut, mutation, trusted, stored, recovered>>

ReplayStep ==
  /\ replaying /\ ~mismatch /\ replayPos < Len(stored)
  /\ LET p == replayPos + 1 IN
       /\ (Slot(p) = 1 \/ Len(replayHosts) >= Turn(p))
       /\ stored[p] = Expected(p)
       /\ replayPos' = p
       /\ replayHosts' = IF Slot(p) = 1 THEN Append(replayHosts, stored[p]) ELSE replayHosts
       /\ rebuilt' = Append(rebuilt, Expected(p))
  /\ UNCHANGED <<h1, h2, cut, mutation, trusted, stored, replaying, mismatch, recovered>>

RejectMismatch ==
  /\ replaying /\ ~mismatch /\ replayPos < Len(stored)
  /\ LET p == replayPos + 1 IN
       /\ Slot(p) # 1 /\ Len(replayHosts) >= Turn(p)
       /\ stored[p] # Expected(p)
  /\ mismatch' = TRUE
  /\ UNCHANGED <<h1, h2, cut, mutation, trusted, stored, replayPos, replayHosts, replaying, recovered, rebuilt>>

FinishReplay ==
  /\ replaying /\ ~mismatch /\ replayPos = Len(stored)
  /\ mutation = 0
  /\ replaying' = FALSE /\ recovered' = TRUE
  /\ rebuilt' = IF Len(replayHosts) = 0 THEN trusted
                ELSE IF Len(replayHosts) = 1 THEN
                  Build(replayHosts[1].value, replayHosts[1].value, N, 0)
                ELSE Build(replayHosts[1].value, replayHosts[2].value, N, 0)
  /\ UNCHANGED <<h1, h2, cut, mutation, trusted, stored, replayPos, replayHosts, mismatch>>

Stutter == recovered /\ UNCHANGED vars
Next == BeginReplay \/ ReplayStep \/ RejectMismatch \/ FinishReplay \/ Stutter
Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ h1 \in 1..2 /\ h2 \in 1..2 /\ cut \in 0..N /\ mutation \in 0..cut
  /\ trusted = Full(h1, h2) /\ Len(stored) = cut
  /\ replayPos \in 0..Len(stored) /\ replayHosts \in Seq(Records)
  /\ Len(replayHosts) <= 2 /\ replaying \in BOOLEAN /\ mismatch \in BOOLEAN
  /\ rebuilt \in Seq(Records) /\ Len(rebuilt) <= N
  /\ recovered \in BOOLEAN

RecoverExpected == recovered => Len(rebuilt) = N
NoSkippedMismatch == mismatch => mutation > 0 /\ replayPos < Len(stored)
FirstMismatchExact == mismatch => replayPos + 1 = mutation
NoAcceptance == recovered => mutation = 0
NoFabricatedHost == replaying => Len(replayHosts) <= Len(stored)
NoRebuiltTail == ~(recovered /\ Len(rebuilt) > Len(stored))
NoFirstMismatch == mismatch => replayPos + 1 = mutation

THEOREM Spec => []TypeOK
THEOREM Spec => []RecoverExpected
THEOREM Spec => []NoSkippedMismatch
THEOREM Spec => []NoAcceptance
THEOREM Spec => []NoFabricatedHost

====
