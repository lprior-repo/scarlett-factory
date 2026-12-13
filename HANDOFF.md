# Slice G HANDOFF — Auth + dispatcher runtime composition (AuthDispatcher agent)

Worktree: ~/src/isoloated/AuthDispatcher (branched from main @ 2204d1a1). Branch: port/auth-dispatcher.
edit tool uses ABSOLUTE paths. NO code comments. Edition 2024, rust 1.97.1.

## Slice scope
Port the Mastra Node/TS auth + dispatcher runtime to Rust and compose it into rust/app so the
front door runs the dispatcher loop natively (no Node) and serves live run-queue slot counts.
Deliverables: mastra-auth crate, factory-dispatcher runtime (serve/slots/effects/pending_store),
mastra-contracts/mastra-pg DispatchLimits, and app wiring (dispatcher worker + live slots).

## CURRENT STATE — ALL 7 RESUME ITEMS DONE + GATED + REPLAYED

1. **parity/factory-dispatch-runtime.rs** (NEW, 458 ln): composition module — PgDecisionEffects
   (admit = AdmissionGate + factory_dispatch_admission::admission with board+item queries;
   prepare = Ok; execute = feed.touch best-effort = RECORDED GAP), PgRunEffects
   (record_run_start -> factory_open_runs::open; report_run_end -> ::end), AppSessionSource +
   LiveRunHost over LiveSession (SessionUnavailable on fresh lab = RECORDED GAP),
   spawn_dispatcher helper (Dispatcher::with_limits + Serve, tokio::spawn, JoinHandle<u64>).
   Registered factory-units.rs L85-86 (`#[path]`+mod) + `pub(crate) use
   factory_dispatch_runtime::run as run_dispatch_worker` L586.
2. **ProjectReads** += `run_slots: Arc<SlotsLedger>` + `dispatch_limits: DispatchLimits`
   (factory-units.rs); every ProjectReads construction site updated (10 parity test files + main.rs).
3. **main.rs**: L518-520 `SlotsLedger::new()` + `DispatchLimits::new(Some(8.0), Some(2.0))`;
   L515-517 `dispatch_enabled = native_only && native_features && MASTRA_FACTORY_WORK_ITEM_SPLIT != dry-run`;
   L528-534 `tokio::spawn(units::run_dispatch_worker(pool, ledger, dispatch_limits, worker_shutdown))`;
   L599-600 ledger+limits into ProjectReads; L639-643 `drain_dispatch_worker` join (dispatch lane);
   L656 `dispatch_result?`. Caps 8/2 from src/mastra/index.ts dispatcher:{maxInFlight:8},
   interactive default 2.
4. **factory-router.rs** run_queue_or_original: L14 `use factory_dispatcher::slots::RunSlots`;
   L700 `RunSlots::new(&storage.run_slots, storage.dispatch_limits)`; L701-708 Slots projected from
   the live ledger (automated in_use/cap, interactive in_use/cap) — replaces hardcoded 0/8, 0/2;
   L1575 mounted via `any(run_queue_or_original)`.
5. **mastra-auth replay** (tests/mastra_auth_replay.rs, 19 replay_* fns, ALL pass) covers 57/57
   fixture keys (tests/fixtures/mastra_auth_replay.json, 1855 ln; auth_route_table_local assertion
   added this session: provider_auth_routes(false,false)+auth_me_route == captured local table).
   **dispatcher replay** (tests/dispatcher_replay.rs, 6 fns + fixtures/dispatcher_replay.jsonl,
   3 scenarios lanes-one-each/expired-lease/stale-binding) passes in factory-dispatcher test.
6. **app `cargo check --features native-only --all-targets`**: rc=0 (only is_parity_database_name
   dead-code warn; A removes that function at merge).
7. **Replays**: run-queue 9/9 (sr.xvcxXa, 0 traps, verdict true, .running==1 .slots.inUse==0
   .queuedCount==4). App recorded 138/138 (0 fallback, 0 skipped) incl. recorded cases auth-me /
   auth-github-connect / auth-github-callback / auth-logout (rust/app-cases/replay-report.md).
   rust-anything 5.2.0 (node 26.15.0).

## Gate evidence (cargo test --locked / clippy --all-targets -D warnings / fmt --check; --manifest-path rust/<crate>/Cargo.toml)
- factory-feed: test rc=0, clippy rc=0, fmt rc=0.
- mastra-contracts: test rc=0 (246 unit + integration), clippy rc=0, fmt rc=0.
- mastra-pg: test rc=0 (unit + PG-gated ignored), clippy rc=0, fmt rc=0.
- factory-dispatcher: test rc=0 (dispatcher_runtime 8 + dispatcher_replay 6), clippy rc=0, fmt rc=0.
- mastra-auth: test rc=0 (19 replay_* ALL pass, 57 keys), clippy rc=0, fmt rc=0.
- app: test rc=0, clippy rc=0, fmt rc=0.
- app --features native-only --all-targets: rc=0.

## Recorded gaps (do NOT expand scope)
- Decision execute = feed.touch best-effort. Original #executeDecision ~100 ln invokeSkill NOT ported.
- Run-driving a real turn = gap (no production TurnRunner; AppSessionSource -> SessionUnavailable).
- branch in FactoryOpenRun = gap (not in ActiveBinding.run).
- mastra-auth crate is ported + replay-tested but NOT wired into the app's auth routes: app auth
  (auth-me/github-connect/github-callback/logout/capabilities/platforms) is served natively by
  parity/factory-mastra-api-auth.rs own logic. mastra-auth is declared an app dep (app/Cargo.toml)
  for adoption; 0 .rs references outside the crate today.

## Merge notes (Main merges; G after H, before E/D/C/A)
- A removes [features] native-only (NEVER re-add) + rewrites main.rs comparison-out; my dispatcher
  wiring (main.rs L515-540, L599-600, L639-656) lands on A's structure at merge.
- app/Cargo.toml: my dep additions (factory-dispatcher, factory-feed, mastra-auth) + A's feature
  removal are different regions (clean union).
- factory-units.rs: my mod registration L85-86 + run_dispatch_worker re-export L586; route agents
  add/keep mods (join merge resolves).
- app-cases/rust-anything.json recorded[]: this slice did NOT change it (= main, 138); multiple
  agents add recorded cases; join merge resolves.
- run-all-replays.sh L286 fix shared with other slices.

## Settled design — factory-dispatcher crate
- slots.rs: SlotsLedger(Arc<Mutex<LedgerState>>, Clone) = source of truth for in-flight counts.
  snapshot()->SlotsInUse{run,interactive,bookkeeping}; adopt(SlotsInUse); release(Slot); clear().
  RunSlots{in_use,cap,interactive:LaneSlots{in_use,cap}} Serialize camelCase {inUse,cap,interactive:{inUse,cap}}
  == original runSlots() (dispatcher.js L540-548).
- dispatcher.rs: Dispatcher{owner,pool,limits,ledger,loop_state}. new=DEFAULT; with_limits; new_with_caps
  normalizes (finite&&>0->floor else 10; finite&&>=0->floor else 2). run_slots()=RunSlots projection.
  run_cycle(now)=claim_cycle(pool,lease,ledger.snapshot(),limits)+ledger.adopt(claims.slots).
  start/stop/wake/finish_cycle/cycle_lease/next_delay_ms.
- effects.rs: SystemClock (WriteClock). Re-export PgDecisionStore/DecisionStore/DecisionEffects/
  DispatchAttempt/Admission/Outcome/Settled.
- pending_store.rs: PgPendingStartStore impl factory_run_start::pending_start::PendingStartStore
  (active_binding/auto_approved_tool/take_renewal_failure/complete/fail). PendingStartRow->PendingStart
  (attempts i32->i64).
- serve.rs: `pub async fn serve<DE,PE,R>(ctx:Serve)->u64`. DE:DecisionEffects+Clone+Send+Sync+'static;
  PE:RunEffects+Clone+Send+'static; R:SessionSource+Clone+Send+'static. Loop: start;
  subscribe_dispatch_wakes; loop{shutdown->stop+break; finish_cycle; run_cycle->spawn_settlements(JoinSet);
  external_wake=(drain_wakes>0||notify); if wake dispatcher.wake(); if finish_cycle continue; if shutdown
  break; delay=busy?POLL_MS:clamp; select!(sleep|wake.notified|shutdown.changed)}. On stop: drain JoinSet
  count settled. spawn_settlements: per claimed decision -> dispatch_decision.

## Settled design — mastra-auth crate
- identity.rs: sanitize_return_to; get_bearer_token; factory_auth_user_id=user.workos_id.or(id);
  factory_auth_org_id; factory_user_org_id=org??format!("user:{user_id}"); factory_auth_tenant;
  to_factory_auth_user(&Value)->Option<FactoryAuthUser>; bearer_token_org_claim; percent_encode/decode;
  state_return_to; return_to_cookie_header; read_return_to_cookie; authenticate_request.
  FactoryAuthUser{id,workos_id,email,name,avatar_url,organization_id,organization_membership_ids}
  all Option skip-none camelCase.
- gate.rs: gate_decision(path,method,accept,url_search,user,organization_allowed)->GateDecision
  {Next,Redirect{location},Json{status,body}}; handle_auth_me; auth_disabled_me; provider_auth_routes;
  build_auth_disabled_routes; auth_me_route; login_decision; callback_decision; logout_decision;
  is_organization_admin; ensure_factory_auth_user; is_factory_telemetry_enabled; provider_capabilities;
  expand_method; form_url_encode.
- credentials.rs: credential_label; get_auth_provider_id; stored_scope_for; run_scope_for; tenant_org_id;
  web_oauth_provider. local_auth.rs: LOCAL_FACTORY_USER; is_loopback_hostname; is_local_request.
  platform_auth_host.rs: is_platform_auth_supported_host.

## Original JS sources
- vendor/mastra-factory-0.32.0-alpha.12.tgz (/tmp/mf/package/dist): rules/dispatcher.js (#executeDecision
  L1076, #recordRunStart L2541, runSlots L540-548, #dispatchPendingStart, #withLease L2451,
  #needsApproval L1062, runLoop L562-580, wake L516-521, caps ctor L480-483);
  storage/domains/open-runs/base.js; boards/phase-automation.js (startsInAutoPhase L23);
  boards/semantics.js (reviewsPullRequest L191, hasPullRequest L125); auth.js (702ln), local-auth.js,
  platform-auth-host.js, provider-credentials.js.
- Main checkout node_modules/@mastra/factory/dist is EMPTY; original JS lives in the vendor tgz.

## Lab environment
- Replay/lab PG: port 55451, user factory, db scarlett_rust_parity. Env SCARLETT_PARITY_DISPOSABLE_DB=yes
  DATABASE_URL=postgres://factory:factory@127.0.0.1:55451/scarlett_rust_parity.
  source ~/src/isoloated/frontdoor-lab-env/frontdoor-lift-env.sh.
- Dispatcher PG tests: SCARLETT_PG_TEST_URL. Oracle: rust/parity/run-dispatcher-oracle.sh (bwrap netns, PG 54339).
- Hold trigger: parity-run-queue-% decisions RAISE 42501 on UPDATE (fixtures) -> native decision claims
  Err during run-queue replay -> slots stay 0 -> 9/9 replay passes.
- rust-anything: PATH=~/.local/share/mise/installs/node/26.15.0/bin:$PATH rust-anything ...

## Gate commands
- cargo test --locked --manifest-path rust/<crate>/Cargo.toml
- cargo clippy --locked --all-targets --manifest-path rust/<crate>/Cargo.toml -- -D warnings
- cargo fmt --manifest-path rust/<crate>/Cargo.toml --check
- cargo check --manifest-path rust/app/Cargo.toml --features native-only --all-targets
- bash rust/parity/check-source-languages.sh
- GOTCHA: `cargo test | grep | head` reports exit 101 via SIGPIPE — read full output for real exit.

## Decisions & reasons
- Ledger as source of truth for in_use (original #runInFlight sets = live in-flight dispatch counts;
  claim capacity derives from them).
- serve generic over SessionSource (assoc type Session: RunHost; dyn impossible).
- Pending starts settle via existing factory_run_start::dispatch_pending_start; PG store impl new in
  dispatcher crate.
- App LiveSession is NOT RunHost -> SessionSource returns SessionUnavailable on fresh lab (matches
  oracle "no session"); full live kickoff = recorded gap.
- Decision execution (execute) = recorded gap (feed.touch best-effort). Original #executeDecision
  ~100ln invokeSkill not ported.
- Run-driving (LiveRunHost driving a real turn) = recorded gap (no production TurnRunner impl).
- branch in FactoryOpenRun = gap (not in ActiveBinding.run).
- admit = port factory_dispatch_admission::admission with board+item queries.
- Caps 8/2 from app config src/mastra/index.ts dispatcher:{maxInFlight:8}; interactive default 2.
- Wake: factory-feed Broker (DISPATCH_WAKE_TOPIC "factory.dispatch" = original pubsub onClaimableWork)
  + in-process Notify for settle tasks.

## Verified type facts — for the admit port
- fbe Decision<'a> (factory-board-engine/src/phase_automation.rs L31): Copy, BORROWED, only 2 variants
  Transition{board:&'a str,stage:&'a str} | InvokeSkill{role:&'a str}. starts_in_auto_phase (L66) matches
  both exhaustively (no Other). factory-board-engine is ALREADY a mastra-pg dep (mastra-pg/Cargo.toml L27).
- GateDecision<'a> (mastra-pg/factory_dispatch_admission.rs L4): 4 variants Transition{board,stage}|
  InvokeSkill{role}|SendMessage|Other. AdmissionGate{decision,actor,..} L37; admission(&AdmissionGate)
  ->Admission L66; reviews_factory_authored_code L53.
- Decision JSON (fixtures phase_automation.json): {"type":"transition","board":..,"stage":..};
  {"type":"invokeSkill","role":..}. parse_decision: transition->Transition, invokeSkill->InvokeSkill;
  sendMessage/other have NO fbe Decision variant -> decide handling at the ItemGate builder.