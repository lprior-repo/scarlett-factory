---- MODULE TurnFinalDrain_TTrace_1798522454 ----
EXTENDS Sequences, TLCExt, TurnFinalDrain, Toolbox, Naturals, TLC

_expression ==
    LET TurnFinalDrain_TEExpression == INSTANCE TurnFinalDrain_TEExpression
    IN TurnFinalDrain_TEExpression!expression
----

_trace ==
    LET TurnFinalDrain_TETrace == INSTANCE TurnFinalDrain_TETrace
    IN TurnFinalDrain_TETrace!trace
----

_inv ==
    ~(
        TLCGet("level") = Len(_TETrace)
        /\
        phase = ("final")
        /\
        finalWasBlocked = (FALSE)
        /\
        joinWasUnmet = (TRUE)
        /\
        held = ({})
        /\
        releaseCount = (1)
        /\
        promptGroupKilled = ({"prompt-a"})
        /\
        routeAnswers = ({})
        /\
        copyState = (("copy-a" :> "killed" @@ "copy-b" :> "killed"))
        /\
        admissions = ({})
        /\
        joinMet = (("copy-a" :> FALSE @@ "copy-b" :> FALSE))
        /\
        history = (<<"started", "scope-held", "parked", "join-unmet", "admission-open", "route-open", "started", "scope-held", "parked", "join-unmet", "prompt-group-killed">>)
        /\
        killed = (TRUE)
        /\
        startedBeforeKill = (TRUE)
        /\
        releaseList = (<<"scope-a">>)
        /\
        heldBeforeKill = (TRUE)
        /\
        routeRequests = ({})
        /\
        parkedBeforeKill = (TRUE)
        /\
        admissionAnswers = ({})
    )
----

_init ==
    /\ phase = _TETrace[1].phase
    /\ routeAnswers = _TETrace[1].routeAnswers
    /\ killed = _TETrace[1].killed
    /\ admissions = _TETrace[1].admissions
    /\ startedBeforeKill = _TETrace[1].startedBeforeKill
    /\ promptGroupKilled = _TETrace[1].promptGroupKilled
    /\ joinMet = _TETrace[1].joinMet
    /\ releaseList = _TETrace[1].releaseList
    /\ releaseCount = _TETrace[1].releaseCount
    /\ admissionAnswers = _TETrace[1].admissionAnswers
    /\ joinWasUnmet = _TETrace[1].joinWasUnmet
    /\ heldBeforeKill = _TETrace[1].heldBeforeKill
    /\ history = _TETrace[1].history
    /\ routeRequests = _TETrace[1].routeRequests
    /\ parkedBeforeKill = _TETrace[1].parkedBeforeKill
    /\ finalWasBlocked = _TETrace[1].finalWasBlocked
    /\ held = _TETrace[1].held
    /\ copyState = _TETrace[1].copyState
----

_next ==
    /\ \E i,j \in DOMAIN _TETrace:
        /\ \/ /\ j = i + 1
              /\ i = TLCGet("level")
        /\ phase  = _TETrace[i].phase
        /\ phase' = _TETrace[j].phase
        /\ routeAnswers  = _TETrace[i].routeAnswers
        /\ routeAnswers' = _TETrace[j].routeAnswers
        /\ killed  = _TETrace[i].killed
        /\ killed' = _TETrace[j].killed
        /\ admissions  = _TETrace[i].admissions
        /\ admissions' = _TETrace[j].admissions
        /\ startedBeforeKill  = _TETrace[i].startedBeforeKill
        /\ startedBeforeKill' = _TETrace[j].startedBeforeKill
        /\ promptGroupKilled  = _TETrace[i].promptGroupKilled
        /\ promptGroupKilled' = _TETrace[j].promptGroupKilled
        /\ joinMet  = _TETrace[i].joinMet
        /\ joinMet' = _TETrace[j].joinMet
        /\ releaseList  = _TETrace[i].releaseList
        /\ releaseList' = _TETrace[j].releaseList
        /\ releaseCount  = _TETrace[i].releaseCount
        /\ releaseCount' = _TETrace[j].releaseCount
        /\ admissionAnswers  = _TETrace[i].admissionAnswers
        /\ admissionAnswers' = _TETrace[j].admissionAnswers
        /\ joinWasUnmet  = _TETrace[i].joinWasUnmet
        /\ joinWasUnmet' = _TETrace[j].joinWasUnmet
        /\ heldBeforeKill  = _TETrace[i].heldBeforeKill
        /\ heldBeforeKill' = _TETrace[j].heldBeforeKill
        /\ history  = _TETrace[i].history
        /\ history' = _TETrace[j].history
        /\ routeRequests  = _TETrace[i].routeRequests
        /\ routeRequests' = _TETrace[j].routeRequests
        /\ parkedBeforeKill  = _TETrace[i].parkedBeforeKill
        /\ parkedBeforeKill' = _TETrace[j].parkedBeforeKill
        /\ finalWasBlocked  = _TETrace[i].finalWasBlocked
        /\ finalWasBlocked' = _TETrace[j].finalWasBlocked
        /\ held  = _TETrace[i].held
        /\ held' = _TETrace[j].held
        /\ copyState  = _TETrace[i].copyState
        /\ copyState' = _TETrace[j].copyState

\* Uncomment the ASSUME below to write the states of the error trace
\* to the given file in Json format. Note that you can pass any tuple
\* to `JsonSerialize`. For example, a sub-sequence of _TETrace.
    \* ASSUME
    \*     LET J == INSTANCE Json
    \*         IN J!JsonSerialize("TurnFinalDrain_TTrace_1798522454.json", _TETrace)

=============================================================================

 Note that you can extract this module `TurnFinalDrain_TEExpression`
  to a dedicated file to reuse `expression` (the module in the 
  dedicated `TurnFinalDrain_TEExpression.tla` file takes precedence 
  over the module `TurnFinalDrain_TEExpression` below).

---- MODULE TurnFinalDrain_TEExpression ----
EXTENDS Sequences, TLCExt, TurnFinalDrain, Toolbox, Naturals, TLC

expression == 
    [
        \* To hide variables of the `TurnFinalDrain` spec from the error trace,
        \* remove the variables below.  The trace will be written in the order
        \* of the fields of this record.
        phase |-> phase
        ,routeAnswers |-> routeAnswers
        ,killed |-> killed
        ,admissions |-> admissions
        ,startedBeforeKill |-> startedBeforeKill
        ,promptGroupKilled |-> promptGroupKilled
        ,joinMet |-> joinMet
        ,releaseList |-> releaseList
        ,releaseCount |-> releaseCount
        ,admissionAnswers |-> admissionAnswers
        ,joinWasUnmet |-> joinWasUnmet
        ,heldBeforeKill |-> heldBeforeKill
        ,history |-> history
        ,routeRequests |-> routeRequests
        ,parkedBeforeKill |-> parkedBeforeKill
        ,finalWasBlocked |-> finalWasBlocked
        ,held |-> held
        ,copyState |-> copyState
        
        \* Put additional constant-, state-, and action-level expressions here:
        \* ,_stateNumber |-> _TEPosition
        \* ,_phaseUnchanged |-> phase = phase'
        
        \* Format the `phase` variable as Json value.
        \* ,_phaseJson |->
        \*     LET J == INSTANCE Json
        \*     IN J!ToJson(phase)
        
        \* Lastly, you may build expressions over arbitrary sets of states by
        \* leveraging the _TETrace operator.  For example, this is how to
        \* count the number of times a spec variable changed up to the current
        \* state in the trace.
        \* ,_phaseModCount |->
        \*     LET F[s \in DOMAIN _TETrace] ==
        \*         IF s = 1 THEN 0
        \*         ELSE IF _TETrace[s].phase # _TETrace[s-1].phase
        \*             THEN 1 + F[s-1] ELSE F[s-1]
        \*     IN F[_TEPosition - 1]
    ]

=============================================================================



Parsing and semantic processing can take forever if the trace below is long.
 In this case, it is advised to uncomment the module below to deserialize the
 trace from a generated binary file.

\*
\*---- MODULE TurnFinalDrain_TETrace ----
\*EXTENDS IOUtils, TurnFinalDrain, TLC
\*
\*trace == IODeserialize("TurnFinalDrain_TTrace_1798522454.bin", TRUE)
\*
\*=============================================================================
\*

---- MODULE TurnFinalDrain_TETrace ----
EXTENDS TurnFinalDrain, TLC

trace == 
    <<
    ([phase |-> "live",finalWasBlocked |-> FALSE,joinWasUnmet |-> FALSE,held |-> {"scope-a"},releaseCount |-> 0,promptGroupKilled |-> {},routeAnswers |-> {},copyState |-> ("copy-a" :> "running" @@ "copy-b" :> "parked"),admissions |-> {"admission-a"},joinMet |-> ("copy-a" :> FALSE @@ "copy-b" :> FALSE),history |-> <<"started", "scope-held", "parked", "join-unmet", "admission-open", "route-open">>,killed |-> FALSE,startedBeforeKill |-> FALSE,releaseList |-> <<>>,heldBeforeKill |-> FALSE,routeRequests |-> {"route-a"},parkedBeforeKill |-> FALSE,admissionAnswers |-> {}]),
    ([phase |-> "live",finalWasBlocked |-> FALSE,joinWasUnmet |-> FALSE,held |-> {"scope-a"},releaseCount |-> 0,promptGroupKilled |-> {},routeAnswers |-> {},copyState |-> ("copy-a" :> "running" @@ "copy-b" :> "parked"),admissions |-> {"admission-a"},joinMet |-> ("copy-a" :> FALSE @@ "copy-b" :> FALSE),history |-> <<"started", "scope-held", "parked", "join-unmet", "admission-open", "route-open", "started">>,killed |-> FALSE,startedBeforeKill |-> TRUE,releaseList |-> <<>>,heldBeforeKill |-> FALSE,routeRequests |-> {"route-a"},parkedBeforeKill |-> FALSE,admissionAnswers |-> {}]),
    ([phase |-> "live",finalWasBlocked |-> FALSE,joinWasUnmet |-> FALSE,held |-> {"scope-a"},releaseCount |-> 0,promptGroupKilled |-> {},routeAnswers |-> {},copyState |-> ("copy-a" :> "running" @@ "copy-b" :> "parked"),admissions |-> {"admission-a"},joinMet |-> ("copy-a" :> FALSE @@ "copy-b" :> FALSE),history |-> <<"started", "scope-held", "parked", "join-unmet", "admission-open", "route-open", "started", "scope-held">>,killed |-> FALSE,startedBeforeKill |-> TRUE,releaseList |-> <<>>,heldBeforeKill |-> TRUE,routeRequests |-> {"route-a"},parkedBeforeKill |-> FALSE,admissionAnswers |-> {}]),
    ([phase |-> "live",finalWasBlocked |-> FALSE,joinWasUnmet |-> FALSE,held |-> {"scope-a"},releaseCount |-> 0,promptGroupKilled |-> {},routeAnswers |-> {},copyState |-> ("copy-a" :> "running" @@ "copy-b" :> "parked"),admissions |-> {"admission-a"},joinMet |-> ("copy-a" :> FALSE @@ "copy-b" :> FALSE),history |-> <<"started", "scope-held", "parked", "join-unmet", "admission-open", "route-open", "started", "scope-held", "parked">>,killed |-> FALSE,startedBeforeKill |-> TRUE,releaseList |-> <<>>,heldBeforeKill |-> TRUE,routeRequests |-> {"route-a"},parkedBeforeKill |-> TRUE,admissionAnswers |-> {}]),
    ([phase |-> "live",finalWasBlocked |-> FALSE,joinWasUnmet |-> TRUE,held |-> {"scope-a"},releaseCount |-> 0,promptGroupKilled |-> {},routeAnswers |-> {},copyState |-> ("copy-a" :> "running" @@ "copy-b" :> "parked"),admissions |-> {"admission-a"},joinMet |-> ("copy-a" :> FALSE @@ "copy-b" :> FALSE),history |-> <<"started", "scope-held", "parked", "join-unmet", "admission-open", "route-open", "started", "scope-held", "parked", "join-unmet">>,killed |-> FALSE,startedBeforeKill |-> TRUE,releaseList |-> <<>>,heldBeforeKill |-> TRUE,routeRequests |-> {"route-a"},parkedBeforeKill |-> TRUE,admissionAnswers |-> {}]),
    ([phase |-> "draining",finalWasBlocked |-> FALSE,joinWasUnmet |-> TRUE,held |-> {"scope-a"},releaseCount |-> 0,promptGroupKilled |-> {"prompt-a"},routeAnswers |-> {},copyState |-> ("copy-a" :> "killed" @@ "copy-b" :> "killed"),admissions |-> {"admission-a"},joinMet |-> ("copy-a" :> FALSE @@ "copy-b" :> FALSE),history |-> <<"started", "scope-held", "parked", "join-unmet", "admission-open", "route-open", "started", "scope-held", "parked", "join-unmet", "prompt-group-killed">>,killed |-> TRUE,startedBeforeKill |-> TRUE,releaseList |-> <<>>,heldBeforeKill |-> TRUE,routeRequests |-> {"route-a"},parkedBeforeKill |-> TRUE,admissionAnswers |-> {}]),
    ([phase |-> "draining",finalWasBlocked |-> FALSE,joinWasUnmet |-> TRUE,held |-> {"scope-a"},releaseCount |-> 0,promptGroupKilled |-> {"prompt-a"},routeAnswers |-> {},copyState |-> ("copy-a" :> "killed" @@ "copy-b" :> "killed"),admissions |-> {},joinMet |-> ("copy-a" :> FALSE @@ "copy-b" :> FALSE),history |-> <<"started", "scope-held", "parked", "join-unmet", "admission-open", "route-open", "started", "scope-held", "parked", "join-unmet", "prompt-group-killed">>,killed |-> TRUE,startedBeforeKill |-> TRUE,releaseList |-> <<>>,heldBeforeKill |-> TRUE,routeRequests |-> {"route-a"},parkedBeforeKill |-> TRUE,admissionAnswers |-> {}]),
    ([phase |-> "draining",finalWasBlocked |-> FALSE,joinWasUnmet |-> TRUE,held |-> {"scope-a"},releaseCount |-> 0,promptGroupKilled |-> {"prompt-a"},routeAnswers |-> {},copyState |-> ("copy-a" :> "killed" @@ "copy-b" :> "killed"),admissions |-> {},joinMet |-> ("copy-a" :> FALSE @@ "copy-b" :> FALSE),history |-> <<"started", "scope-held", "parked", "join-unmet", "admission-open", "route-open", "started", "scope-held", "parked", "join-unmet", "prompt-group-killed">>,killed |-> TRUE,startedBeforeKill |-> TRUE,releaseList |-> <<>>,heldBeforeKill |-> TRUE,routeRequests |-> {},parkedBeforeKill |-> TRUE,admissionAnswers |-> {}]),
    ([phase |-> "draining",finalWasBlocked |-> FALSE,joinWasUnmet |-> TRUE,held |-> {},releaseCount |-> 1,promptGroupKilled |-> {"prompt-a"},routeAnswers |-> {},copyState |-> ("copy-a" :> "killed" @@ "copy-b" :> "killed"),admissions |-> {},joinMet |-> ("copy-a" :> FALSE @@ "copy-b" :> FALSE),history |-> <<"started", "scope-held", "parked", "join-unmet", "admission-open", "route-open", "started", "scope-held", "parked", "join-unmet", "prompt-group-killed">>,killed |-> TRUE,startedBeforeKill |-> TRUE,releaseList |-> <<"scope-a">>,heldBeforeKill |-> TRUE,routeRequests |-> {},parkedBeforeKill |-> TRUE,admissionAnswers |-> {}]),
    ([phase |-> "final",finalWasBlocked |-> FALSE,joinWasUnmet |-> TRUE,held |-> {},releaseCount |-> 1,promptGroupKilled |-> {"prompt-a"},routeAnswers |-> {},copyState |-> ("copy-a" :> "killed" @@ "copy-b" :> "killed"),admissions |-> {},joinMet |-> ("copy-a" :> FALSE @@ "copy-b" :> FALSE),history |-> <<"started", "scope-held", "parked", "join-unmet", "admission-open", "route-open", "started", "scope-held", "parked", "join-unmet", "prompt-group-killed">>,killed |-> TRUE,startedBeforeKill |-> TRUE,releaseList |-> <<"scope-a">>,heldBeforeKill |-> TRUE,routeRequests |-> {},parkedBeforeKill |-> TRUE,admissionAnswers |-> {}])
    >>
----


=============================================================================

---- CONFIG TurnFinalDrain_TTrace_1798522454 ----

INVARIANT
    _inv

CHECK_DEADLOCK
    \* CHECK_DEADLOCK off because of PROPERTY or INVARIANT above.
    FALSE

INIT
    _init

NEXT
    _next

CONSTANT
    _TETrace <- _trace

ALIAS
    _expression
=============================================================================
\* Generated on Mon Dec 28 23:34:15 CST 2026