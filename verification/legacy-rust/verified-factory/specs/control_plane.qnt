module control_plane {
  const SLOTS: Set[int]
  const TENANTS: Set[int]
  const KEYS: Set[int]

  type JobSlot = {
    tenant_id: int,
    status: str, // "Empty" | "Queued" | "Running" | "Completed" | "Revoked"
    fence: int,
    idem_key: int,
  }

  var slots: int -> JobSlot
  var global_fence: int

  pure val EMPTY_SLOT: JobSlot = {
    tenant_id: 0,
    status: "Empty",
    fence: 0,
    idem_key: 0,
  }

  // Deterministic lowest free slot (matches Rust `ControlPlaneEngine` linear scan 1-to-1)
  pure def min_slot(s: Set[int]): int =
    s.fold(999999, (acc, x) => if (x < acc) x else acc)

  action init = all {
    slots' = SLOTS.mapBy(_ => EMPTY_SLOT),
    global_fence' = 0,
  }

  action submit = {
    nondet tenant_id = TENANTS.oneOf()
    nondet idem_key = KEYS.oneOf()
    val already_exists = SLOTS.exists(i =>
      slots.get(i).status != "Empty"
        and slots.get(i).tenant_id == tenant_id
        and slots.get(i).idem_key == idem_key
    )
    val free_slots = SLOTS.filter(i => slots.get(i).status == "Empty")
    if (already_exists) {
      all {
        slots' = slots,
        global_fence' = global_fence,
      }
    } else {
      val free_slot = min_slot(free_slots)
      val next_fence = global_fence + 1
      all {
        free_slots.size() > 0,
        global_fence' = next_fence,
        slots' = slots.set(free_slot, {
          tenant_id: tenant_id,
          status: "Queued",
          fence: next_fence,
          idem_key: idem_key,
        }),
      }
    }
  }

  action start = {
    nondet tenant_id = TENANTS.oneOf()
    nondet slot = SLOTS.oneOf()
    val s = slots.get(slot)
    all {
      s.status == "Queued",
      s.tenant_id == tenant_id,
      global_fence' = global_fence + 1,
      slots' = slots.set(slot, { ...s, status: "Running", fence: global_fence + 1 }),
    }
  }

  // Faithfully models fencing token guard (matches Rust `ControlError::StaleFence`)
  action complete = {
    nondet tenant_id = TENANTS.oneOf()
    nondet slot = SLOTS.oneOf()
    val s = slots.get(slot)
    val fence = s.fence
    all {
      s.status == "Running",
      s.tenant_id == tenant_id,
      s.fence == fence,
      fence > 0,
      global_fence' = global_fence,
      slots' = slots.set(slot, { ...s, status: "Completed" }),
    }
  }

  action revoke = {
    nondet tenant_id = TENANTS.oneOf()
    nondet slot = SLOTS.oneOf()
    val s = slots.get(slot)
    all {
      s.status == "Running" or s.status == "Queued",
      s.tenant_id == tenant_id,
      global_fence' = global_fence,
      slots' = slots.set(slot, { ...s, status: "Revoked" }),
    }
  }

  action step = any {
    submit,
    start,
    complete,
    revoke,
  }

  val fence_bounds = SLOTS.forall(i =>
    if (slots.get(i).status == "Empty")
      slots.get(i).fence == 0
    else
      slots.get(i).fence > 0 and slots.get(i).fence <= global_fence
  )

  val unique_idempotency = SLOTS.forall(i =>
    SLOTS.forall(j =>
      (i != j and slots.get(i).status != "Empty" and slots.get(j).status != "Empty")
        implies not(
          slots.get(i).tenant_id == slots.get(j).tenant_id
            and slots.get(i).idem_key == slots.get(j).idem_key
        )
    )
  )

  val safety = global_fence >= 0 and fence_bounds and unique_idempotency
}

module control_plane_small {
  import control_plane(
    SLOTS = Set(0, 1, 2, 3),
    TENANTS = Set(1, 2),
    KEYS = Set(10, 20)
  ).*
}
