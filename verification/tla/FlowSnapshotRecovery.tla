---- MODULE FlowSnapshotRecovery ----
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS Values, MaxRecords, MaxEpoch

VARIABLES committed, snapshotSeq, snapshotData, snapshotUsable, restoreOK,
  disk, epoch, readEpoch, phase, cursor, candidate, published, publishEpoch,
  source

vars == <<committed, snapshotSeq, snapshotData, snapshotUsable, restoreOK,
  disk, epoch, readEpoch, phase, cursor, candidate, published, publishEpoch,
  source>>

Histories == UNION {[1..n -> Values] : n \in 0..MaxRecords}

Init ==
  /\ committed \in Histories
  /\ snapshotSeq \in 0..Len(committed)
  /\ snapshotData = SubSeq(committed, 1, snapshotSeq)
  /\ snapshotUsable \in BOOLEAN
  /\ restoreOK \in BOOLEAN
  /\ disk \in SUBSET (1..Len(committed))
  /\ epoch = 1
  /\ readEpoch = 1
  /\ phase = "snapshot"
  /\ cursor = 0
  /\ candidate = <<>>
  /\ published = <<>>
  /\ publishEpoch = 0
  /\ source = "none"

PrefixPresent == (1..snapshotSeq) \subseteq disk

ReadSnapshot ==
  /\ phase = "snapshot"
  /\ epoch = readEpoch
  /\ IF snapshotUsable /\ PrefixPresent /\ restoreOK
        THEN /\ cursor' = snapshotSeq
             /\ candidate' = snapshotData
             /\ source' = "snapshot"
        ELSE /\ cursor' = 0
             /\ candidate' = <<>>
             /\ source' = "full"
  /\ phase' = "tail"
  /\ UNCHANGED <<committed, snapshotSeq, snapshotData, snapshotUsable,
       restoreOK, disk, epoch, readEpoch, published, publishEpoch>>

ReadRecord ==
  /\ phase = "tail"
  /\ epoch = readEpoch
  /\ cursor < Len(committed)
  /\ cursor + 1 \in disk
  /\ candidate' = Append(candidate, committed[cursor + 1])
  /\ cursor' = cursor + 1
  /\ UNCHANGED <<committed, snapshotSeq, snapshotData, snapshotUsable,
       restoreOK, disk, epoch, readEpoch, phase, published, publishEpoch, source>>

RejectGap ==
  /\ phase = "tail"
  /\ cursor < Len(committed)
  /\ cursor + 1 \notin disk
  /\ phase' = "rejected"
  /\ UNCHANGED <<committed, snapshotSeq, snapshotData, snapshotUsable,
       restoreOK, disk, epoch, readEpoch, cursor, candidate, published,
       publishEpoch, source>>

ReconcileAndPublish ==
  /\ phase = "tail"
  /\ cursor = Len(committed)
  /\ epoch = readEpoch
  /\ published' = candidate
  /\ publishEpoch' = epoch
  /\ phase' = "published"
  /\ UNCHANGED <<committed, snapshotSeq, snapshotData, snapshotUsable,
       restoreOK, disk, epoch, readEpoch, cursor, candidate, source>>

Takeover ==
  /\ epoch < MaxEpoch
  /\ epoch' = epoch + 1
  /\ UNCHANGED <<committed, snapshotSeq, snapshotData, snapshotUsable,
       restoreOK, disk, readEpoch, phase, cursor, candidate, published,
       publishEpoch, source>>

RejectStale ==
  /\ phase \in {"snapshot", "tail"}
  /\ epoch # readEpoch
  /\ phase' = "rejected"
  /\ UNCHANGED <<committed, snapshotSeq, snapshotData, snapshotUsable,
       restoreOK, disk, epoch, readEpoch, cursor, candidate, published,
       publishEpoch, source>>

Done ==
  /\ phase \in {"published", "rejected"}
  /\ UNCHANGED vars

Next == ReadSnapshot \/ ReadRecord \/ RejectGap \/ ReconcileAndPublish
  \/ Takeover \/ RejectStale \/ Done

TypeOK ==
  /\ committed \in Histories
  /\ snapshotSeq \in 0..Len(committed)
  /\ snapshotData \in Histories
  /\ snapshotUsable \in BOOLEAN
  /\ restoreOK \in BOOLEAN
  /\ disk \subseteq 1..Len(committed)
  /\ epoch \in 1..MaxEpoch
  /\ readEpoch \in 1..MaxEpoch
  /\ phase \in {"snapshot", "tail", "published", "rejected"}
  /\ cursor \in 0..Len(committed)
  /\ candidate \in Histories
  /\ published \in Histories
  /\ publishEpoch \in 0..MaxEpoch
  /\ source \in {"none", "snapshot", "full"}

ReplayedPrefix == candidate = SubSeq(committed, 1, cursor)
PublishedExact == phase = "published" => published = committed
PublicationFenced == phase = "published" => publishEpoch = readEpoch
RejectedUnpublished == phase = "rejected" => publishEpoch = 0
FullReplayRequiresCompleteLog ==
  (phase = "published" /\ source = "full") => disk = 1..Len(committed)

Spec == Init /\ [][Next]_vars
====
