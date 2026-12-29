---- MODULE GraphRegionBoundary ----
EXTENDS Naturals, FiniteSets, TLC

FirstRegion == {"first_copy"}
SecondRegion == {"boundary", "second_copy"}
Boundary == {"boundary"}
AllCopies == FirstRegion \cup SecondRegion

VARIABLES stage, firstTokens, secondTokens, firstDone, secondDone,
          firstExit, secondExit, secondStarted

vars == <<stage, firstTokens, secondTokens, firstDone, secondDone,
          firstExit, secondExit, secondStarted>>

Init ==
    /\ stage = "first_entry"
    /\ firstTokens = {}
    /\ secondTokens = {}
    /\ firstDone = {}
    /\ secondDone = {}
    /\ firstExit = FALSE
    /\ secondExit = FALSE
    /\ secondStarted = FALSE

FirstExpand ==
    /\ stage = "first_entry"
    /\ stage' = "first_body"
    /\ firstTokens' = FirstRegion
    /\ UNCHANGED <<secondTokens, firstDone, secondDone,
                   firstExit, secondExit, secondStarted>>

CompleteFirst(c) ==
    /\ stage = "first_body"
    /\ c \in firstTokens
    /\ c \notin firstDone
    /\ firstDone' = firstDone \cup {c}
    /\ UNCHANGED <<stage, firstTokens, secondTokens, secondDone,
                   firstExit, secondExit, secondStarted>>

FirstExit ==
    /\ stage = "first_body"
    /\ firstDone = firstTokens
    /\ firstTokens = FirstRegion
    /\ stage' = "boundary"
    /\ firstExit' = TRUE
    /\ UNCHANGED <<firstTokens, secondTokens, firstDone, secondDone,
                   secondExit, secondStarted>>

SecondStart ==
    /\ stage = "boundary"
    /\ firstExit
    /\ ~secondStarted
    /\ stage' = "second_entry"
    /\ secondTokens' = Boundary
    /\ secondStarted' = TRUE
    /\ UNCHANGED <<firstTokens, secondDone, firstDone,
                   firstExit, secondExit>>

SecondExpand ==
    /\ stage = "second_entry"
    /\ secondStarted
    /\ stage' = "second_body"
    /\ secondTokens' = SecondRegion
    /\ UNCHANGED <<firstTokens, firstDone, secondDone,
                   firstExit, secondExit, secondStarted>>

CompleteSecond(c) ==
    /\ stage = "second_body"
    /\ c \in secondTokens
    /\ c \notin secondDone
    /\ secondDone' = secondDone \cup {c}
    /\ UNCHANGED <<stage, firstTokens, secondTokens, firstDone,
                   firstExit, secondExit, secondStarted>>

SecondExit ==
    /\ stage = "second_body"
    /\ secondDone = secondTokens
    /\ secondTokens = SecondRegion
    /\ stage' = "done"
    /\ secondExit' = TRUE
    /\ UNCHANGED <<firstTokens, secondTokens, firstDone, secondDone,
                   firstExit, secondStarted>>

Terminal ==
    /\ stage = "done"
    /\ UNCHANGED vars

Next ==
    \/ FirstExpand
    \/ \E c \in FirstRegion : CompleteFirst(c)
    \/ FirstExit
    \/ SecondStart
    \/ SecondExpand
    \/ \E c \in SecondRegion : CompleteSecond(c)
    \/ SecondExit
    \/ Terminal

TypeOK ==
    /\ stage \in {"first_entry", "first_body", "boundary", "second_entry", "second_body", "done"}
    /\ firstTokens \subseteq FirstRegion
    /\ secondTokens \subseteq SecondRegion
    /\ firstDone \subseteq FirstRegion
    /\ secondDone \subseteq SecondRegion
    /\ firstExit \in BOOLEAN
    /\ secondExit \in BOOLEAN
    /\ secondStarted \in BOOLEAN

NoCrossing ==
    /\ firstTokens \cap SecondRegion = {}
    /\ secondTokens \cap FirstRegion = {}
    /\ firstDone \cap SecondRegion = {}
    /\ secondDone \cap FirstRegion = {}

BoundaryBelongsToSecond ==
    /\ secondStarted => Boundary \subseteq secondTokens
    /\ firstTokens \cap Boundary = {}
    /\ firstDone \cap Boundary = {}

FirstDoesNotSwallowSecondStart ==
    /\ stage = "first_entry" => ~secondStarted
    /\ stage = "first_body" => ~secondStarted
    /\ stage = "boundary" => ~secondStarted
    /\ firstTokens \cap Boundary = {}

OrderedRegions ==
    /\ firstExit => firstDone = FirstRegion
    /\ secondStarted => firstExit
    /\ secondExit => secondStarted

ExitCompleteness ==
    /\ firstExit => stage \in {"boundary", "second_entry", "second_body", "done"}
    /\ secondExit => stage = "done"

Safety ==
    /\ TypeOK
    /\ NoCrossing
    /\ BoundaryBelongsToSecond
    /\ FirstDoesNotSwallowSecondStart
    /\ OrderedRegions
    /\ ExitCompleteness

Spec == Init /\ [][Next]_vars

====
