module lease_pool {
  const NODES: Set[int]

  // -1 represents None (lease is free); otherwise a valid node ID in NODES.
  var owner: int
  var fence: int
  var last_seen: int -> int

  action init = all {
    owner' = -1,
    fence' = 0,
    last_seen' = NODES.mapBy(_ => 0),
  }

  action acquire = {
    nondet node = NODES.oneOf()
    all {
      owner == -1,
      owner' = node,
      fence' = fence + 1,
      last_seen' = last_seen.set(node, fence + 1),
    }
  }

  action release = {
    nondet node = NODES.oneOf()
    all {
      owner == node,
      owner' = -1,
      fence' = fence,
      last_seen' = last_seen,
    }
  }

  action force_revoke = all {
    owner != -1,
    owner' = -1,
    fence' = fence,
    last_seen' = last_seen,
  }

  action step = any {
    acquire,
    release,
    force_revoke,
  }

  // Inductive safety invariant (provable unbounded in Veil / Lean 4)
  val non_negative_fence = fence >= 0
  val valid_owner = owner == -1 or NODES.contains(owner)
  val fence_dominance = NODES.forall(n => last_seen.get(n) <= fence)
  val owner_holds_current_fence =
    owner == -1 or (fence > 0 and last_seen.get(owner) == fence)

  val safety =
    non_negative_fence
      and valid_owner
      and fence_dominance
      and owner_holds_current_fence
}

module lease_pool_3 {
  import lease_pool(NODES = Set(0, 1, 2)).*
}
