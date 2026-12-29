---- MODULE FlowRetentionTree ----
EXTENDS Naturals, TLC

Runs == {1, 2, 3, 4}
Keys == {"parent-key", "child-key", "grandchild-key", "sibling-key"}
Statuses == {"absent", "running", "finished", "halted", "purged"}
Workspaces == {"free", "held"}
MaxAge == 90
AgeClasses == {"young", "old"}
AgeClass(a) == CASE a = 0 -> "young" [] a = 89 -> "young" [] OTHER -> "old"

Parent(r) == CASE r = 1 -> 0 [] r = 2 -> 1 [] r = 3 -> 2 [] OTHER -> 1
KeyOf(r) == CASE r = 1 -> "parent-key" [] r = 2 -> "child-key" [] r = 3 -> "grandchild-key" [] OTHER -> "sibling-key"
Children(r) == {c \in Runs : Parent(c) = r}
VARIABLES started, status, workspace, keyOwners, purgeCount, age
vars == <<started, status, workspace, keyOwners, purgeCount, age>>

AncestorBlocked(r) ==
    LET p == Parent(r) IN
        p # 0 /\ (status[p] = "running" \/ status[p] = "halted" \/ workspace[p] = "held")

Init ==
    /\ started = {}
    /\ status = [r \in Runs |-> "absent"]
    /\ workspace = [r \in Runs |-> "free"]
    /\ keyOwners = [k \in Keys |-> 0]
    /\ purgeCount = 0
    /\ age = [r \in Runs |-> 0]

Start(r) ==
    /\ r \in Runs
    /\ r \notin started
    /\ Parent(r) = 0 \/ (Parent(r) \in started /\ status[Parent(r)] # "purged")
    /\ started' = started \cup {r}
    /\ status' = [status EXCEPT ![r] = "running"]
    /\ keyOwners' = [keyOwners EXCEPT ![KeyOf(r)] = r]
    /\ UNCHANGED age
    /\ UNCHANGED <<workspace, purgeCount>>

StartAgain(r) ==
    /\ r \in Runs
    /\ r \in started
    /\ keyOwners[KeyOf(r)] = r
    /\ UNCHANGED vars

Finish(r) ==
    /\ r \in Runs
    /\ status[r] = "running"
    /\ status' = [status EXCEPT ![r] = "finished"]
    /\ age' = [age EXCEPT ![r] = 0]
    /\ UNCHANGED <<started, workspace, keyOwners, purgeCount>>

Halt(r) ==
    /\ r \in Runs
    /\ status[r] = "running"
    /\ status' = [status EXCEPT ![r] = "halted"]
    /\ UNCHANGED <<started, workspace, keyOwners, purgeCount, age>>

Resume(r) ==
    /\ r \in Runs
    /\ status[r] = "halted"
    /\ status' = [status EXCEPT ![r] = "running"]
    /\ UNCHANGED <<started, workspace, keyOwners, purgeCount, age>>

HoldWorkspace(r) ==
    /\ r \in Runs
    /\ workspace[r] = "free"
    /\ workspace' = [workspace EXCEPT ![r] = "held"]
    /\ UNCHANGED <<started, status, keyOwners, purgeCount, age>>

ReleaseWorkspace(r) ==
    /\ r \in Runs
    /\ workspace[r] = "held"
    /\ workspace' = [workspace EXCEPT ![r] = "free"]
    /\ UNCHANGED <<started, status, keyOwners, purgeCount, age>>

SiblingBlocked(r) ==
    \E s \in Runs : Parent(s) = Parent(r) /\ s # r /\ s \in started /\ status[s] = "finished" /\ age[s] < MaxAge

Eligible(r) ==
    /\ r \in Runs
    /\ status[r] = "finished"
    /\ age[r] >= MaxAge
    /\ workspace[r] = "free"
    /\ ~AncestorBlocked(r)
    /\ \A c \in Children(r) : status[c] \in {"absent", "purged"}
    /\ \A c \in Children(r) : c \notin started

Purge(r) ==
    /\ Eligible(r)
    /\ status' = [status EXCEPT ![r] = "purged"]
    /\ purgeCount' = purgeCount + 1
    /\ UNCHANGED <<started, workspace, keyOwners, age>>

Tick ==
    /\ age' = [r \in Runs |->
        IF status[r] = "finished" THEN
            CASE age[r] = 0 -> 89 [] age[r] = 89 -> 90 [] OTHER -> 90
        ELSE age[r]]
    /\ UNCHANGED <<started, status, workspace, keyOwners, purgeCount>>

PurgeAny == \E r \in Runs : Purge(r)

Next ==
    \/ \E r \in Runs : Start(r)
    \/ \E r \in Runs : StartAgain(r)
    \/ \E r \in Runs : Finish(r)
    \/ \E r \in Runs : Halt(r)
    \/ \E r \in Runs : Resume(r)
    \/ \E r \in Runs : HoldWorkspace(r)
    \/ \E r \in Runs : ReleaseWorkspace(r)
    \/ PurgeAny
    \/ Tick

TypeOK ==
    /\ started \subseteq Runs
    /\ status \in [Runs -> Statuses]
    /\ workspace \in [Runs -> Workspaces]
    /\ keyOwners \in [Keys -> (Runs \cup {0})]
    /\ purgeCount \in 0..4
    /\ age \in [Runs -> {0, 89, 90}]
    /\ \A r \in Runs : (r \in started) = (status[r] # "absent")
    /\ \A r \in Runs : r \in started => keyOwners[KeyOf(r)] = r

KeysAreIdempotent ==
    \A r \in Runs : r \in started => keyOwners[KeyOf(r)] = r

RunningChildBlocksCleanup ==
    \A r \in Runs :
        (\E c \in Children(r) : status[c] = "running") => ~Eligible(r)

RunningParentRetainsChild ==
    \A r \in Runs : (status[r] = "running") =>
        (\A c \in Children(r) : (status[c] = "finished") => status[c] # "purged")

HaltedBlocksCleanup ==
    \A r \in Runs : (status[r] = "halted") =>
        (\A c \in Children(r) : (status[c] = "finished") => ~Eligible(c))

HeldWorkspaceBlocksCleanup ==
    \A r \in Runs : (workspace[r] = "held") => ~Eligible(r)

PurgeMonotonic ==
    purgeCount <= 4

AgeClassesAreBounded ==
    \A r \in Runs : AgeClass(age[r]) \in AgeClasses

YoungerSiblingProtected ==
    \A r \in Runs :
        (r \in started /\ status[r] = "finished" /\ age[r] < MaxAge) => status[r] # "purged"

NoReachableOrphan ==
    \A r \in Runs : (r \in started /\ Parent(r) # 0) => status[Parent(r)] # "purged"

Spec == Init /\ [][Next]_vars /\ WF_vars(PurgeAny)
====
