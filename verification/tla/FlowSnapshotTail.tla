---- MODULE FlowSnapshotTail ----
EXTENDS Naturals, Sequences, TLC

CONSTANTS Owners, Records, Batches, MaxTurns, SnapCadence, BadData

Active == "active"
Crashed == "crashed"
Recovering == "recovering"
Loaded == "loaded"
Published == "published"
NoCrash == "none"
BeforeCommit == "before_commit"
AfterCommit == "after_commit"
Good == "good"
Corrupt == "corrupt"
Incompatible == "incompatible"
NoSource == "none"
SnapshotSource == "snapshot"
FallbackSource == "fallback"

VARIABLES owner, epoch, phase, crashKind, turnNo, pending, committed,
  snapshotData, snapshotSeq, snapshotStatus, durableTail, tailStatus,
  candidate, source, published, publishedFromSnapshot, crashBaseline

vars == <<owner, epoch, phase, crashKind, turnNo, pending, committed,
  snapshotData, snapshotSeq, snapshotStatus, durableTail, tailStatus,
  candidate, source, published, publishedFromSnapshot, crashBaseline>>

Init ==
  /\ owner = CHOOSE o \in Owners : TRUE
  /\ epoch = 1
  /\ phase = Active
  /\ crashKind = NoCrash
  /\ turnNo = 0
  /\ pending = <<>>
  /\ committed = <<>>
  /\ snapshotData = <<>>
  /\ snapshotSeq = 0
  /\ snapshotStatus = Good
  /\ durableTail = <<>>
  /\ tailStatus = Good
  /\ candidate = <<>>
  /\ source = NoSource
  /\ published = <<>>
  /\ publishedFromSnapshot = FALSE
  /\ crashBaseline = <<>>

StartTurn(b) ==
  /\ phase = Active
  /\ pending = <<>>
  /\ b \in Batches
  /\ pending' = CASE
      b = "b1" -> <<"r1", "r2">>
    [] b = "b2" -> <<"r3">>
    [] b = "b3" -> <<"r4", "r5">>
    [] OTHER -> <<"r6">>
  /\ UNCHANGED <<owner, epoch, phase, crashKind, turnNo, committed,
    snapshotData, snapshotSeq, snapshotStatus, durableTail, tailStatus,
    candidate, source, published, publishedFromSnapshot, crashBaseline>>

CommitTurn ==
  /\ phase = Active
  /\ pending # <<>>
  /\ turnNo < MaxTurns
  /\ committed' = committed \o pending
  /\ turnNo' = turnNo + 1
  /\ pending' = <<>>
  /\ IF (turnNo + 1) % SnapCadence = 0
        THEN snapshotData' = committed \o pending
        ELSE snapshotData' = snapshotData
  /\ IF (turnNo + 1) % SnapCadence = 0
        THEN snapshotSeq' = Len(committed \o pending)
        ELSE snapshotSeq' = snapshotSeq
  /\ IF (turnNo + 1) % SnapCadence = 0
        THEN durableTail' = <<>>
        ELSE durableTail' = SubSeq(committed \o pending, snapshotSeq + 1, Len(committed \o pending))
  /\ IF (turnNo + 1) % SnapCadence = 0
        THEN snapshotStatus' = Good
        ELSE snapshotStatus' = snapshotStatus
  /\ tailStatus' = Good
  /\ UNCHANGED <<owner, epoch, phase, crashKind, candidate, source,
    published, publishedFromSnapshot, crashBaseline>>

CrashBeforeCommit ==
  /\ phase = Active
  /\ pending # <<>>
  /\ phase' = Crashed
  /\ crashKind' = BeforeCommit
  /\ pending' = <<>>
  /\ crashBaseline' = committed
  /\ UNCHANGED <<owner, epoch, turnNo, committed, snapshotData,
    snapshotSeq, snapshotStatus, durableTail, tailStatus, candidate,
    source, published, publishedFromSnapshot>>

CrashAfterCommit ==
  /\ phase = Active
  /\ pending = <<>>
  /\ committed # <<>>
  /\ phase' = Crashed
  /\ crashKind' = AfterCommit
  /\ crashBaseline' = committed
  /\ UNCHANGED <<owner, epoch, turnNo, pending, committed, snapshotData,
    snapshotSeq, snapshotStatus, durableTail, tailStatus, candidate,
    source, published, publishedFromSnapshot>>

Takeover(o) ==
  /\ phase = Crashed
  /\ o \in Owners
  /\ o # owner
  /\ owner' = o
  /\ epoch' = epoch + 1
  /\ phase' = Recovering
  /\ candidate' = <<>>
  /\ source' = NoSource
  /\ publishedFromSnapshot' = FALSE
  /\ UNCHANGED <<crashKind, turnNo, pending, committed, snapshotData,
    snapshotSeq, snapshotStatus, durableTail, tailStatus, published,
    crashBaseline>>

DamageSnapshot ==
  /\ phase = Recovering
  /\ snapshotStatus = Good
  /\ snapshotStatus' = Corrupt
  /\ snapshotData' = <<BadData>>
  /\ UNCHANGED <<owner, epoch, phase, crashKind, turnNo, pending,
    committed, snapshotSeq, durableTail, tailStatus, candidate, source,
    published, publishedFromSnapshot, crashBaseline>>

IncompatibleSnapshot ==
  /\ phase = Recovering
  /\ snapshotStatus = Good
  /\ snapshotStatus' = Incompatible
  /\ UNCHANGED <<owner, epoch, phase, crashKind, turnNo, pending,
    committed, snapshotData, snapshotSeq, durableTail, tailStatus,
    candidate, source, published, publishedFromSnapshot, crashBaseline>>

DamageTail ==
  /\ phase = Recovering
  /\ tailStatus = Good
  /\ tailStatus' = Corrupt
  /\ durableTail' = <<BadData>>
  /\ UNCHANGED <<owner, epoch, phase, crashKind, turnNo, pending,
    committed, snapshotData, snapshotSeq, snapshotStatus, candidate,
    source, published, publishedFromSnapshot, crashBaseline>>

TruncateTail ==
  /\ phase = Recovering
  /\ tailStatus = Good
  /\ Len(durableTail) > 0
  /\ tailStatus' = Corrupt
  /\ durableTail' = SubSeq(durableTail, 1, Len(durableTail) - 1)
  /\ UNCHANGED <<owner, epoch, phase, crashKind, turnNo, pending,
    committed, snapshotData, snapshotSeq, snapshotStatus, candidate,
    source, published, publishedFromSnapshot, crashBaseline>>

LoadSnapshot ==
  /\ phase = Recovering
  /\ snapshotStatus = Good
  /\ tailStatus = Good
  /\ snapshotData \o durableTail = committed
  /\ candidate' = snapshotData \o durableTail
  /\ source' = SnapshotSource
  /\ phase' = Loaded
  /\ UNCHANGED <<owner, epoch, crashKind, turnNo, pending, committed,
    snapshotData, snapshotSeq, snapshotStatus, durableTail, tailStatus,
    published, publishedFromSnapshot, crashBaseline>>

LoadFallback ==
  /\ phase = Recovering
  /\ (snapshotStatus # Good \/ tailStatus # Good \/ snapshotData \o durableTail # committed)
  /\ candidate' = committed
  /\ source' = FallbackSource
  /\ phase' = Loaded
  /\ UNCHANGED <<owner, epoch, crashKind, turnNo, pending, committed,
    snapshotData, snapshotSeq, snapshotStatus, durableTail, tailStatus,
    published, publishedFromSnapshot, crashBaseline>>

Publish ==
  /\ phase = Loaded
  /\ candidate = committed
  /\ published' = candidate
  /\ publishedFromSnapshot' = (source = SnapshotSource)
  /\ phase' = Published
  /\ UNCHANGED <<owner, epoch, crashKind, turnNo, pending, committed,
    snapshotData, snapshotSeq, snapshotStatus, durableTail, tailStatus,
    candidate, source, crashBaseline>>

Next ==
  (\E b \in Batches : StartTurn(b))
  \/ CommitTurn
  \/ CrashBeforeCommit
  \/ CrashAfterCommit
  \/ (\E o \in Owners : Takeover(o))
  \/ DamageSnapshot
  \/ IncompatibleSnapshot
  \/ DamageTail
  \/ TruncateTail
  \/ LoadSnapshot
  \/ LoadFallback
  \/ Publish

TypeOK ==
  /\ owner \in Owners
  /\ epoch \in Nat
  /\ phase \in {Active, Crashed, Recovering, Loaded, Published}
  /\ crashKind \in {NoCrash, BeforeCommit, AfterCommit}
  /\ turnNo \in 0..MaxTurns
  /\ pending \in Seq(Records)
  /\ committed \in Seq(Records)
  /\ snapshotData \in Seq(Records)
  /\ snapshotSeq \in 0..Len(committed)
  /\ snapshotStatus \in {Good, Corrupt, Incompatible}
  /\ durableTail \in Seq(Records)
  /\ tailStatus \in {Good, Corrupt}
  /\ candidate \in Seq(Records)
  /\ source \in {NoSource, SnapshotSource, FallbackSource}
  /\ published \in Seq(Records)
  /\ publishedFromSnapshot \in BOOLEAN
  /\ crashBaseline \in Seq(Records)
  /\ Len(committed) <= MaxTurns * 2

SnapshotPinned ==
  snapshotStatus = Good => snapshotData = SubSeq(committed, 1, snapshotSeq)

LoadedExact ==
  phase = Loaded => candidate = committed

PublishedExact ==
  phase = Published => published = committed

CorruptionNeverPublished ==
  (snapshotStatus # Good \/ tailStatus # Good) => ~publishedFromSnapshot

CrashPreservesCommitted ==
  crashKind \in {BeforeCommit, AfterCommit} => committed = crashBaseline

Safety == TypeOK /\ SnapshotPinned /\ LoadedExact /\ PublishedExact
  /\ CorruptionNeverPublished /\ CrashPreservesCommitted

Spec == Init /\ [][Next]_vars
THEOREM Spec => []TypeOK
THEOREM Spec => []SnapshotPinned
THEOREM Spec => []LoadedExact
THEOREM Spec => []PublishedExact
THEOREM Spec => []CorruptionNeverPublished
THEOREM Spec => []CrashPreservesCommitted
====
