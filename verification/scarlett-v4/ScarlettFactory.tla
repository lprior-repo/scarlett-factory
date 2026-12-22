------------------------- MODULE ScarlettFactory -------------------------
EXTENDS Naturals, Sequences, FiniteSets
\* Engineering contract v4 (implementation baseline 42db5275). Standard modules
\* only. Run each .cfg independently. The HTTP contract is in ScarlettHTTP.tla.
\* Spec covers the job lifecycle, GraphSpec the dependency and cache protocol,
\* Rollout and runbook checks follow. Catalog values are reference data.
\* Counts and thresholds are integers. Fractional historical observations
\* are decimal strings. ASCII punctuation preserves TLC portability.
CONSTANT Fault
Revision == "42db5275b5b7662dad856f82d5b56b9e70ce7832"
RequirementIndex ==
  <<[id |-> "LLM-001",
      stage |-> "M0",
      rule |-> "Require a live model response and matching provider identity for a live result.",
      depends_on |-> <<>>,
      acceptance |-> <<"A02">>,
      model_properties |-> <<"ELiveWitnessComplete",
        "EHybridIsExplicit">>,
      section |-> "inference"],
    [id |-> "SCH-001",
      stage |-> "M5",
      rule |-> "Fence a grant by work ID, generation and pinned parent. Bound active slots.",
      depends_on |-> <<>>,
      acceptance |-> <<"A01",
        "A06",
        "A11",
        "A13",
        "A14">>,
      model_properties |-> <<"Progress",
        "GDependencies",
        "GCapacity",
        "GFenced">>,
      section |-> "scheduler"],
    [id |-> "CAS-001",
      stage |-> "M5",
      rule |-> "Authorize each read and pin immutable BLAKE3 objects for the reader lifetime.",
      depends_on |-> <<>>,
      acceptance |-> <<"A12",
        "A18">>,
      model_properties |-> <<"GAuthorized",
        "GImmutable">>,
      section |-> "transport"],
    [id |-> "VER-001",
      stage |-> "M4",
      rule |-> "Require the exact candidate, current policy, passing protected tests and independent authority.",
      depends_on |-> <<"LLM-001">>,
      acceptance |-> <<"A07",
        "A08",
        "A09",
        "A10">>,
      model_properties |-> <<"ReleaseSafe",
        "Outcome">>,
      section |-> "verification"],
    [id |-> "PUB-001",
      stage |-> "M4",
      rule |-> "Update by expected parent, reconcile uncertain outcomes and suppress duplicate effects.",
      depends_on |-> <<"VER-001">>,
      acceptance |-> <<"A15",
        "A16",
        "A17">>,
      model_properties |-> <<"ReleaseSafe",
        "Recovered">>,
      section |-> "execution"],
    [id |-> "BUD-001",
      stage |-> "M4",
      rule |-> "Reserve once per call. Hold unknown charges until reconciled and settle once.",
      depends_on |-> <<>>,
      acceptance |-> <<"A03">>,
      model_properties |-> <<"BudgetSafe">>,
      section |-> "inference"],
    [id |-> "CACHE-001",
      stage |-> "M5",
      rule |-> "Allow one current producer per equivalent authorized action. Discard late output and settle its cost.",
      depends_on |-> <<"BUD-001",
        "CAS-001">>,
      acceptance |-> <<"A11",
        "A18">>,
      model_properties |-> <<"GFenced",
        "GJoinExactlyOnce">>,
      section |-> "fleet"],
    [id |-> "TURN-001",
      stage |-> "M3",
      rule |-> "Preserve tool approvals, resume state and bounded complete exchanges.",
      depends_on |-> <<"LLM-001">>,
      acceptance |-> <<"A03",
        "A04",
        "A05">>,
      model_properties |-> <<"ToolSafety",
        "ERestartReplayStable">>,
      section |-> "inference"],
    [id |-> "FORM-001",
      stage |-> "M4",
      rule |-> "Check publication invariants and compare traces with real adapters.",
      depends_on |-> <<"PUB-001">>,
      acceptance |-> <<"A09",
        "A15">>,
      model_properties |-> <<"Outcome",
        "CatalogOK">>,
      section |-> "formal"],
    [id |-> "SELF-001",
      stage |-> "M8",
      rule |-> "Keep the evaluator outside candidate control and roll back on regressions.",
      depends_on |-> <<"FORM-001",
        "SCH-001",
        "CACHE-001">>,
      acceptance |-> <<"A19",
        "A20">>,
      model_properties |-> <<"LunaPromotionGate",
        "LunaRollbackSafe">>,
      section |-> "self_review"],
    [id |-> "API-001",
      stage |-> "M4",
      rule |-> "Every HTTP operation meets the contract for its kind. Reads change nothing. Refused or unavailable calls change nothing. A mutating call passes the local-caller gate unless it is auth bootstrap. A request ID takes effect once. A natural key stays unique. A delete removes every descendant. An external effect is recorded before it is sent and reconciled before any resend. Streams stay bounded.",
      depends_on |-> <<"SCH-001",
        "PUB-001">>,
      acceptance |-> <<"A01",
        "A16",
        "A17",
        "A18">>,
      model_properties |-> <<"HReadsPure",
        "HRefusalHasNoEffect",
        "HUnavailableHasNoEffect",
        "HRequestIdOnce",
        "HNaturalKeyUnique",
        "HNoOrphans",
        "HExternalAtMostOnce",
        "HExternalResolves",
        "HStreamsBounded",
        "HEveryOperationServes">>,
      section |-> "endpoints"]>>
Acceptance ==
  [A01 |-> [stimulus |-> "Retry one request, vary expectedRevision or surrounding whitespace, then change card, role, skill or arguments.",
      expected |-> "One durable decision. Replay equivalent input after preflight. Reject conflicting input and stale first submissions.",
      reasons |-> <<"accepted">>],
    A02 |-> [stimulus |-> "Model endpoint lists models but refuses inference.",
      expected |-> "Live case fails visibly. No scripted substitution or tool execution.",
      reasons |-> <<"no-live">>],
    A03 |-> [stimulus |-> "Turn reaches the round cap with approvals on and off.",
      expected |-> "Exhaustion is distinct from completion. Resume preserves the target durable budget.",
      reasons |-> <<"exhausted">>],
    A04 |-> [stimulus |-> "Duplicate, late or mismatched approval arrives.",
      expected |-> "One effect at most for the exact current call and arguments.",
      reasons |-> <<"accepted">>],
    A05 |-> [stimulus |-> "Historical context exceeds the projection limit.",
      expected |-> "The model receives complete exchanges and bounded recent context. Full replay remains intact.",
      reasons |-> <<"accepted">>],
    A06 |-> [stimulus |-> "Cancellation occurs while queued, running or draining.",
      expected |-> "No new child after cancellation. Cleanup and slot recovery are observable.",
      reasons |-> <<"cancelled">>],
    A07 |-> [stimulus |-> "Required reviewer is unavailable, slow, malformed or the author.",
      expected |-> "Evidence incomplete. No independent model approval claimed.",
      reasons |-> <<"review-incomplete">>],
    A08 |-> [stimulus |-> "A test command is filtered, selects zero cases, ignores a mandatory case or merely checks compilation.",
      expected |-> "Publication blocked. Record why the manifest was unsatisfied.",
      reasons |-> <<"filter",
        "empty",
        "ignore",
        "check">>],
    A09 |-> [stimulus |-> "A receipt is stale, wrong-tree, wrong-policy or issued by the wrong authority.",
      expected |-> "No publication and a typed reason.",
      reasons |-> <<"tree",
        "issuer",
        "policy",
        "expired",
        "generation">>],
    A10 |-> [stimulus |-> "The last permitted repair fails.",
      expected |-> "No further unverified edit. Reported tree matches the last checked tree.",
      reasons |-> <<"failed-repair">>],
    A11 |-> [stimulus |-> "Two workers compute the same authorized action and one loses its lease.",
      expected |-> "One accepted result. Stale generation rejected even if content matches.",
      reasons |-> <<"accepted">>],
    A12 |-> [stimulus |-> "An image or index changes while pinned.",
      expected |-> "No mutable replacement exposed to readers. Quarantine the object and invalidate dependent work.",
      reasons |-> <<"changed-image">>],
    A13 |-> [stimulus |-> "A host dies between durable claim and worker acknowledgment.",
      expected |-> "A new epoch reconciles the claim. Committed work is never silently lost.",
      reasons |-> <<"accepted">>],
    A14 |-> [stimulus |-> "A notification is dropped under sustained load.",
      expected |-> "Poll recovery discovers durable work. Lease renewal and completion remain live.",
      reasons |-> <<"accepted">>],
    A15 |-> [stimulus |-> "Two or more verified candidates race on the same target.",
      expected |-> "One wins each expected-head update. Every loser is re-based and reverified, or ends with generation-exhausted or budget-exhausted when its funded retries run out.",
      reasons |-> <<"accepted",
        "generation-exhausted",
        "budget-exhausted">>],
    A16 |-> [stimulus |-> "The PR provider succeeds and the local audit write fails.",
      expected |-> "Reconciliation repairs the audit and subscription without a duplicate PR.",
      reasons |-> <<"accepted">>],
    A17 |-> [stimulus |-> "A missing Git comparison ref or failed diff is encountered.",
      expected |-> "Explicit error. Never return a misleading clean branch.",
      reasons |-> <<"diff-error">>],
    A18 |-> [stimulus |-> "Tenant or credential scope changes before execution.",
      expected |-> "Reject or reauthorize before effects. No cross-scope cache or client reuse.",
      reasons |-> <<"scope-changed">>],
    A19 |-> [stimulus |-> "The evaluator detects a protected-policy edit.",
      expected |-> "Separate trust-boundary review. The candidate cannot approve weakened tests.",
      reasons |-> <<"separate-policy-review">>],
    A20 |-> [stimulus |-> "The live trial regresses on correctness or cost.",
      expected |-> "Stop new grants, reconcile ongoing effects, roll back and retain evidence.",
      reasons |-> <<"rolled-back">>]]
Roadmap ==
  [M0 |-> [name |-> "Re-establish baseline",
      work |-> "Pin the exact checkout and dependency locks. Build the native app, UI, verifier and replay tools. Record one real model request, one replay and one hybrid change.",
      exit |-> "Fresh host reproduces the witness, scope and receipt. A failed live call cannot silently switch providers."],
    M1 |-> [name |-> "One native run",
      work |-> "Move disposable orchestration from the operator harness into Rust using the existing lab, loopback Git and replay components. Keep live and scripted modes explicit.",
      exit |-> "One invocation produces a machine-readable decision, timings and evidence. Unknown options, missing tools and unsafe destinations fail closed."],
    M2 |-> [name |-> "Compiler and admission",
      work |-> "Prepare a trusted compiler image once per host. Defer expensive sandbox setup until a tool actually runs. Introduce bounded asynchronous admission and hold capacity through process cleanup.",
      exit |-> "Repeated jobs avoid compiler copies, cancelled waits consume no slot, process limits hold and clean verification still runs."],
    M3 |-> [name |-> "One turn engine",
      work |-> "Reconcile the synchronous streaming controller with the asynchronous turn loop. Move lifecycle, approval and accounting into shared transitions.",
      exit |-> "Captured input yields equivalent requests, paired observations, persisted rows and terminal reasons, including resume and cancellation."],
    M4 |-> [name |-> "Durable policy",
      work |-> "Add scoped contracts, reservations, effect identities, receipts, verifier identity, audit recovery and a protected release owner.",
      exit |-> "Replay and crash tests leave one logical publication. A builder cannot approve its own candidate."],
    M5 |-> [name |-> "Host caches and scheduling",
      work |-> "Add immutable local artifact storage, private overlays, fenced single-flight execution, ready queues, dependency counters and bounded grants.",
      exit |-> "All cache misses, producer crashes, expired generations and moved bases are accounted for in deterministic and live tests."],
    M6 |-> [name |-> "Distributed trials",
      work |-> "Extend worker leases, transport and locality hints across hosts. Run the fixed and scaled hardware matrix.",
      exit |-> "Compare verified throughput, token cost and p99 latency through saturation with no safety regression."],
    M7 |-> [name |-> "Specialized speed work",
      work |-> "Benchmark binary frames, rkyv indexes, alternate owned codecs, compiler optimizations and memory layout.",
      exit |-> "Retain a change only if a representative end-to-end benchmark demonstrates a material improvement."],
    M8 |-> [name |-> "Controlled self-improvement",
      work |-> "Let the incumbent run Scarlett changes through the same verifier, shadow scheduler and release controls.",
      exit |-> "Independent approval, measured outcome, downtime test and rollback rehearsal complete."]]
Targets ==
  <<[id |-> "PERF-001",
      metric |-> "kernel_64_p99",
      operator |-> "lt",
      value |-> 100,
      unit |-> "us",
      conditions |-> "64-command batch on one named core. Zero steady-state heap allocations for common transitions.",
      status |-> "proposed"],
    [id |-> "PERF-002",
      metric |-> "warm_dispatch_p99",
      operator |-> "lt",
      value |-> 10,
      unit |-> "ms",
      conditions |-> "Warm one-region p99 with free credits. Include durable commit and delivery.",
      status |-> "proposed"],
    [id |-> "TOK-001",
      metric |-> "uncached_input_reduction_per_accepted_change",
      operator |-> "gte",
      value |-> 30,
      unit |-> "percent",
      conditions |-> "Uncached input tokens per accepted outcome with identical quality and coverage.",
      status |-> "proposed"]>>
DocOverview ==
  [title |-> "Operating decision",
    notes |-> <<"Scope Rust orchestration, distributed execution, inference, verification, performance and rollout",
      "One work item should produce one independently verified change. A hundred agents should share the expensive inputs, keep their edits isolated and compete for capacity only when they can make progress.",
      "Operating decision. Keep the Rust application, Tokio, Rig, PostgreSQL and the existing UI. Put deterministic decisions in a small Rust core. Give the model a narrow task, the worker an isolated workspace and the verifier independent authority. Measure accepted changes per hour and their cost, including failed attempts.",
      "Release boundary. Real Qwen inference and a model-requested Cargo test have been demonstrated. In the published fixture, Qwen supplied the correction and a scripted provider requested the four execution tools. Full autonomous publication, multi-host throughput and production formal refinement remain open.",
      "Present refers to the pinned source. Measured refers to an earlier run or lab. Proposed describes a design or target that still requires validation.">>,
    summary |-> <<[evidence |-> "Measured locally",
        result |-> "25.11 s",
        scope |-> "Model request through publication, restart, replay and fresh test in one hybrid run"],
      [evidence |-> "Measured in the lab",
        result |-> "2.90x",
        scope |-> "Throughput with a shared read-only compiler image on a small Cargo fixture at four concurrent jobs"],
      [evidence |-> "Proposed target",
        result |-> "<10 ms",
        scope |-> "Warm p99 from eligible work to worker acceptance in one region when capacity is available"]>>]
DocBaseline ==
  [title |-> "What Scarlett owns today",
    notes |-> <<"Present. The implementation baseline is [Scarlett Factory upstream archive at 42db5275](historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832). The repository holds 3,547 tracked files, including 2,375 Rust files and 41 Cargo manifests. One Cargo workspace with four members owns the application: scarlett-core holds deterministic decisions, scarlett-runtime holds adapters and workers, scarlett-server serves HTTP and scarlett-web builds the Dioxus interface. rust/ keeps tools, replay, Velvet workloads and the Verified Factory workspace.",
      "This is a repository-wide inventory and a focused review of execution, verification and storage paths. It does not establish line-by-line review, successful execution of every endpoint or passing tests for this revision.">>,
    changes_since_the_previous_integration |-> [notes |-> <<"The [44-commit change set](historical-revisions://f84e2533-42db5275) touched 2,997 files, adding 61,005 lines and removing 98,900. Most of the churn is the consolidation into four crates. Preserve these behaviors when moving ownership.">>,
      migration_guards |-> <<[area |-> "Model assignment",
          preserve |-> "Trusted card assignments for local RTX 5090 and 3090 lanes persist with the work binding. Existing assignments with obsolete personal scope are repaired.",
          block_if |-> "Replaying a start changes the selected lane, or a credential is picked from the wrong scope."],
        [area |-> "Controller and drafts",
          preserve |-> "Drafts survive workspace changes. A stale selected thread cannot receive a send. The UI explains absent model setup.",
          block_if |-> "A restored draft is sent to a different thread or intake changes after a failed start."],
        [area |-> "Workspace and skills",
          preserve |-> "Explicit owner edits, registry install/update/removal, nested ignores and path-qualified duplicate skill names.",
          block_if |-> "A worker gains broader file permissions or selects an ambiguous skill silently."],
        [area |-> "Events and data",
          preserve |-> "Observe committed workflow changes, preserve historical dataset versions, replay concurrent board moves, and retain live streams and suspended tasks on rejected recovery.",
          block_if |-> "Uncommitted work leaks to a reader, or recovery duplicates or loses a live operation."],
        [area |-> "Source integrations",
          preserve |-> "Origin cards track PR close/reopen events. Signed pushes without build work are handled.",
          block_if |-> "Redelivery causes a new effect or moves an unrelated card."],
        [area |-> "Readiness and streaming",
          preserve |-> "Dispatcher shutdown coverage, scoped observer thresholds and bounded speech response streaming.",
          block_if |-> "An inactive dispatcher appears ready or a slow client can grow an unbounded queue."],
        [area |-> "Four-crate consolidation",
          preserve |-> "Package boundaries checked by the architecture example. Decisions live in scarlett-core.",
          block_if |-> "A decision moves back into an adapter, or the workspace stops sharing one lockfile."],
        [area |-> "Publication evidence",
          preserve |-> "Named, unfiltered Cargo test evidence and Ed25519 receipts bound to tree, base, generation, artifact, toolchain, branch and expiry.",
          block_if |-> "A filtered, empty or compile-only run authorizes publication, or a receipt verifies against a key the builder holds."],
        [area |-> "Dispatch and recovery",
          preserve |-> "Atomic claims across stages, fenced reclaim and turn recovery after restart.",
          block_if |-> "A later-stage failure leaves an earlier lease, or a restarted worker repeats a committed effect."],
        [area |-> "Jira",
          preserve |-> "Retired in 1f953cc9 with its status route and replays.",
          block_if |-> "Jira code or routes return without a decision that restores the adapter."]>>],
    existing_components_and_their_target_ownership |-> [notes |-> <<"Paths are relative to the repository root. Former package names under rust/ map to the modules below.",
        "Consolidation rule. Inventory callers and replay fixtures before moving a function. Move the decision into its owner, keep a compatibility adapter, then remove the old decision only when an equivalent replacement has passed the same positive and negative cases.">>,
      ownership |-> <<[responsibility |-> "Boot and local operations",
          source |-> "scarlett-server/src/main.rs, rust/deploy-native-rs, rust/factory-ops-cli, deploy/systemd",
          decision |-> "Keep one service composition root and explicit configuration for each process role. The application listener binds loopback only."],
        [responsibility |-> "HTTP, web and compatibility",
          source |-> "scarlett-server/src/api/factory-router.rs, scarlett-web/src, scarlett-runtime/src/mcp, rust/browser-parity",
          decision |-> "Preserve paths, typed errors, streaming order and feature flags. Narrow handlers to parsing and authorization. Every operation meets API-001."],
        [responsibility |-> "Cards and intent",
          source |-> "scarlett-runtime/src/boards, scarlett-core/src/board_engine, scarlett-core/src/board_workflow, scarlett-core/src/decisions, scarlett-runtime/src/run_start",
          decision |-> "Own contracts, revisions, proposals and approvals once. Changes require a durable decision."],
        [responsibility |-> "Dispatch",
          source |-> "scarlett-runtime/src/dispatcher, scarlett-core/src/contracts, scarlett-runtime/src/pg, scarlett-server/src/api/factory-dispatch-runtime.rs",
          decision |-> "Preserve claims and PostgreSQL fencing. Validate the pure cycle against the adapter by differential replay."],
        [responsibility |-> "Agent execution",
          source |-> "scarlett-runtime/src/turn, scarlett-runtime/src/turn_pg, scarlett-runtime/src/providers, scarlett-server/src/api/factory-controller-turn.rs",
          decision |-> "Make one state transition path authoritative for streaming and resumption. Keep provider-specific translation at the edge."],
        [responsibility |-> "Workspace and tools",
          source |-> "scarlett-runtime/src/sandbox, scarlett-runtime/src/workspace, scarlett-runtime/src/session_runtime, scarlett-runtime/src/run_start/checkout.rs",
          decision |-> "Put checkout ownership, process limits and artifact handling under the worker supervisor."],
        [responsibility |-> "Review",
          source |-> "rust/verified-factory, rust/review-approval-rs, scarlett-server/src/api/factory-verification.rs, scarlett-runtime/src/bin/scarlett-verify.rs",
          decision |-> "Keep the local review board. A standalone verifier holds the receipt signing key."],
        [responsibility |-> "Signals",
          source |-> "scarlett-runtime/src/feed, scarlett-runtime/src/metrics, scarlett-runtime/src/events, scarlett-runtime/src/flow, scarlett-runtime/src/health",
          decision |-> "Derive dashboards from committed events. Keep analytical queries off the scheduler."],
        [responsibility |-> "Providers and integrations",
          source |-> "scarlett-runtime/src/github, scarlett-runtime/src/gitlab, scarlett-runtime/src/linear, scarlett-runtime/src/slack, scarlett-runtime/src/auth",
          decision |-> "Retain provider-specific adapters. Resolve credentials in the active scope immediately before use. Jira is retired."],
        [responsibility |-> "Specialized workloads",
          source |-> "rust/velvet-feeder-rs, rust/velvet-merge-rs, scarlett-runtime/src/reconcile, scarlett-runtime/src/reconcile_attach",
          decision |-> "Preserve workload policies without creating a second writer for the same target reference."]>>]]
DocArchitecture ==
  [title |-> "A small core with explicit effects",
    notes |-> <<"Proposed. A control process decides what may happen. Worker processes execute approved effects. A separate verifier determines whether the resulting tree meets its contract. The release service alone may update the protected Git target.",
      "Target architecture -- one repository partition",
      "v scoped commands / revision check / idempotency v",
      "<-> commit intent and reservation before granting an effect <->",
      "v candidate digest / pinned base / protected test manifest v",
      "Only compact identifiers and bounded decisions cross the scheduler. Workers fetch large objects by reference. Failed checks return findings to the same funded work item.">>,
    items |-> <<"Product intent -- Objective, baseline, owner, budget and deadline",
      "Operator -- Board, approvals, cancellation and exceptions",
      "Integrations -- Git events, external issues and workflow triggers",
      "Deterministic scheduler -- Single writer / bounded ready queues / credits / lease generations / timers",
      "PostgreSQL -- Claims, ownership, budgets, event log and outbox",
      "Rust workers -- Rig, context, patch tools, Cargo and isolated execution",
      "Artifact storage -- Immutable bytes, manifests, local NVMe and scoped access",
      "Independent verifier -- Fresh checkout, required checks, receipts and expiry",
      "Release owner -- Approval, fence check, expected Git head and audit",
      "Outcome observer -- Quality, cost, recovery, regressions and rollback">>,
    three_loops_and_two_verdicts |-> [sequence |-> <<"Product loop. An objective has a baseline, a falsifiable prediction, an outcome window and accountable owner. Define the cost ceiling and failure conditions before starting work.",
        "Engineering loop. The builder proposes a candidate. Independent checks return pass, repairable failure, infrastructure failure or a contract ambiguity. Only verified candidates enter integration.",
        "Operations loop. Observe the actual result of a release, compare it with the baseline and continue, pause or roll back. Decisions are recorded against the deployed version.">>,
      notes |-> <<"Release eligibility answers whether this exact candidate may ship now. Observed outcome answers whether shipping it helped. An eligible release may later be refuted. A compelling business outcome cannot retroactively excuse missing evidence.">>],
    which_ideas_belong_in_scarlett |-> [references |-> <<[project |-> "Rig",
          adopt |-> "Model and streaming adapters, provider selection, tool schemas, usage reporting.",
          exclude |-> "A second independent authority over approvals, budgets or retries."],
        [project |-> "Goose and oi-kit",
          adopt |-> "Composable agent state, pre-execution checks, paired tool calls and results.",
          exclude |-> "Desktop UI, general extension hosting and a second runtime."],
        [project |-> "Swiftide",
          adopt |-> "Task dependencies, explicit joins, bounded parallel indexing and verification.",
          exclude |-> "Duplicating the factory scheduler for ordinary agent turns."],
        [project |-> "ForgeCode",
          adopt |-> "Deterministic parallel repository search, result deduplication, targeted editing and compact context.",
          exclude |-> "A separate project-state store."],
        [project |-> "Kwaak",
          adopt |-> "Historical patterns for isolated workspaces, summaries and lifecycle hooks.",
          exclude |-> "An unmaintained production dependency."],
        [project |-> "OpenHands and SDK",
          adopt |-> "Detect stuck attempts, match actions with observations, reconnect by cursor, separate evaluation from execution.",
          exclude |-> "Porting the whole Python platform. Reimplement only the tested behavior needed by the Rust factory."]>>,
      notes |-> <<"This is a capability map. Preserve dependency licenses and attribution when using upstream code. Record an explicit version and an exit plan before adopting any additional runtime dependency.">>]]
DocExecution ==
  [title |-> "Follow one change from card to release",
    notes |-> <<"A work item requests a correction to a Rust addition function. The existing implementation subtracts. The protected test expects adding three and two to yield five. This small case is useful because it exercises real model, workspace, test, publication and recovery boundaries with an unambiguous result.">>,
    steps |-> <<[step |-> "01 / Intake",
        action |-> "Check revision on first admission. Replay a stored decision for the same normalized effect after preflight. Freeze task, scope, acceptance clauses and policy.",
        evidence |-> "Organization, project, work item, request ID, revision and contract digest."],
      [step |-> "02 / Approval",
        action |-> "A decision authorizes the planned operation. Enforce role, destination, allowed tools and spend limit.",
        evidence |-> "Decision ID and scope. A changed proposal invalidates stale approval."],
      [step |-> "03 / Grant",
        action |-> "Claim work, persist owner epoch and attempt generation, reserve resources and budget.",
        evidence |-> "Committed grant, lease deadline and a unique effect ID."],
      [step |-> "04 / Bind",
        action |-> "Resolve repository connection, Git base, worker, model lane, session and thread.",
        evidence |-> "Exact immutable base, live binding and selected model scope."],
      [step |-> "05 / Retrieve",
        action |-> "Assemble only needed definitions, failing evidence and the allowed file list.",
        evidence |-> "Source spans and revision references plus a context budget."],
      [step |-> "06 / Propose",
        action |-> "Rig streams the response. Validate any tool name, arguments, limits and current permission before execution.",
        evidence |-> "Provider identity, usage, call ID and approval where required."],
      [step |-> "07 / Materialize",
        action |-> "Create a private candidate workspace and apply the diff to the pinned parent.",
        evidence |-> "Canonical changed paths, Git tree, patch digest and untouched protected test."],
      [step |-> "08 / Check",
        action |-> "Run targeted checks first. Require the full policy set at release.",
        evidence |-> "Exit status, selected test count, executed test IDs, toolchain and log digest."],
      [step |-> "09 / Verify",
        action |-> "Independent worker checks a fresh materialization, validates the exact tree and issues a scoped decision.",
        evidence |-> "Durable receipt binding candidate, base, checks, policy, authority and expiry."],
      [step |-> "10 / Integrate",
        action |-> "Reconfirm owner, cancellation order, evidence and destination at delivery. Create an absent feature ref today. Protected integration requires a separate expected-head comparison.",
        evidence |-> "Provider result, new head and audit link. Lost response enters reconciliation."],
      [step |-> "11 / Recover",
        action |-> "Restart and replay original intake. Compare saved history and reconcile the external effect.",
        evidence |-> "One logical request, no extra grant or branch, no missing observation."],
      [step |-> "12 / Observe",
        action |-> "Track the deployed result over the agreed window.",
        evidence |-> "Outcome verdict, cost, regressions, deployment ID and rollback decision."]>>,
    identity_that_survives_retries |-> [notes |-> <<"The following are required logical records. Existing database tables can satisfy parts of them. Migrate additively and keep stable external IDs.">>,
      identities |-> <<[record |-> "Contract",
          identity |-> "Tenant, item, revision, acceptance manifest, limits, target and risk tier",
          owner |-> "Intake owner"],
        [record |-> "Attempt",
          identity |-> "Contract ID, attempt ID, parent attempt, input snapshot, model policy and lease generation",
          owner |-> "Dispatcher"],
        [record |-> "Tool effect",
          identity |-> "Attempt, call ID, normalized argument digest, authorization scope and expiry",
          owner |-> "Controller"],
        [record |-> "Candidate",
          identity |-> "Repository, base commit, tree, patch, build inputs and provenance",
          owner |-> "Worker"],
        [record |-> "Verification",
          identity |-> "Candidate, mandatory check IDs, checker versions, results, signer and expiry",
          owner |-> "Independent verifier"],
        [record |-> "Publication",
          identity |-> "Destination, expected head, candidate, verification IDs, approval and provider receipt",
          owner |-> "Release owner"],
        [record |-> "Outcome",
          identity |-> "Deployment, baseline, measurement window, confidence and rollback state",
          owner |-> "Operator"]>>],
    recovery_states |-> [notes |-> <<"A work item moves through proposed -> approved -> ready -> leased -> running -> candidate -> verifying -> eligible -> publishing -> published. Waiting for approval, retrying, cancelled, exhausted, rejected and reconciliation pending are explicit states. A worker may report completion. Only the current owner can commit that transition. A restarted worker reads committed state before attempting another effect.">>],
    publication |-> [branch |-> "Create an absent non-default ref with an empty Git lease after checking the pinned parent and tree. Reconcile by reading the exact remote ref and commit.",
      manual |-> "The operator authorizes a distinct commit, push or PR. Inspect HEAD, the remote ref or the provider PR respectively.",
      integration |-> "Proposed protected head CAS by the release service. A changed parent consumes the attempt. Retire authority before funded retry or terminal refusal.",
      identity |-> <<"tenant",
        "project",
        "request_id",
        "owner_epoch",
        "generation",
        "parent",
        "candidate_digest",
        "destination",
        "expected_before",
        "effect_kind",
        "effect_id">>],
    replay |-> [scope |-> <<"org",
        "project",
        "requestId">>,
      match |-> <<"card",
        "role",
        "skillName",
        "arguments">>,
      normalization |-> "Trim by the handler whitespace predicate. Preserve internal spaces and omitted arguments.",
      expectedRevision |-> "Required and checked against the live revision on first admission only. Replays still require preflight.",
      conflict |-> "Reject changed normalized effect inputs. Serialize concurrent admissions to one durable decision."],
    exhaustion |-> [retry |-> "After a parent mismatch at seal or delivery, retire the attempt and invalidate pins, decision and proof. Preserve recorded charges, effects and history.",
      order |-> <<"generation-exhausted",
        "budget-exhausted",
        "queue">>,
      admission |-> "Recheck capacity and funding atomically. Reverify a fresh attempt against its new parent."]]
DocScheduler ==
  [title |-> "Keep the decision loop predictable",
    notes |-> <<"Present. The mounted dispatcher uses PostgreSQL claims, a local broker and wake notifications. The separate Verified Factory engine demonstrates fixed-capacity state and fencing. The two paths have different responsibilities. Their equivalence has not been established.">>,
    items |-> <<"Inside the target core -- One ordered transition. Compact IDs, slot generations, timestamps supplied as inputs, credits, dependency counts, ready queues and a bounded list of proposed effects.",
      "Outside the core -- All potentially slow work. SQL, model calls, network I/O, file reads, hashing, JSON, tool execution, proof tools, logging and UI distribution.">>,
    ownership_and_layout |-> [items |-> <<"Start with one writer for the active scheduler state of a repository partition. Hundreds of jobs may execute independently. Give each protected target reference one integration owner. Add partitions when measurements show contention.",
        "Preallocate slot storage, generation counters, ready queues by service class, a free list, indexed deadlines and a bounded completion mailbox. Separate hot status fields from large descriptions. Use a measured threshold for switching from small linear tables to indexed lookup.",
        "Give every slot a generation. Fence replacement writers with a durable epoch. Check tenant, attempt, epoch, generation and expiry on updates. Refuse counter overflow. A stale completion may enter the audit log but cannot change the winner.",
        "Keep deduplication records beyond active slot reuse. Reclaim a slot only after settlement is durable. Define a replay horizon and an explicit expired-request response. The current reference engine retains terminal slots, so adding a lookup index alone will not solve exhaustion.">>],
    dispatch_cycle |-> [sequence |-> <<"Drain a bounded batch of completions, cancellations, expirations and newly admitted work. Supply time and deterministic tie-breaks explicitly.",
        "Reject duplicate commands and stale leases. Apply completed dependency counts exactly once. Release large dependency fans in bounded chunks.",
        "Admit required recovery work and protect interactive capacity. Apply eligibility, privacy and capability constraints before comparing locality or cost.",
        "Reserve slot, spend, CPU, memory, GPU and verifier capacity. Construct a bounded effect list. Assert resource conservation on entry and exit.",
        "Commit the grant and outbox record together. If commit fails, discard the proposed effects and reconcile ambiguous outcomes by their stable IDs.",
        "Wake the worker after commit. Preserve retry polling for lost notifications. On takeover, rebuild from a consistent snapshot and committed event cursor.">>],
    backpressure_and_persistence |-> [notes |-> <<"Use per-partition queues with both count and byte caps. Block new speculative generation before starving renewals, settlements or repair. A busy worker returns a typed retry outcome. Never silently drop completion messages. Batch compatible database writes while preserving grant order, per-tenant fairness and durable acknowledgment. Do not hold a transaction open during model inference or Git operations.",
        "TigerBeetle discipline. Put hard bounds on memory and work per transition. Assert legal states on both sides of every transition. Use checked arithmetic, deterministic simulation and replayable fault seeds. Adopt the engineering practices without adding a new database to the release path.">>,
      backpressure |-> <<[condition |-> "Idle to ready",
          response |-> "Wake on durable commit. Poll only as a recovery mechanism when notifications are missed."],
        [condition |-> "Verifiers saturated",
          response |-> "Reduce builder admissions and prioritize nearly complete work. Reserve completion and renewal capacity."],
        [condition |-> "Expensive operation waiting for approval",
          response |-> "Persist the call and policy, release scarce resources, and resume by exact call ID."],
        [condition |-> "Writer crash after commit",
          response |-> "A new epoch reconstructs the grant. Replay an idempotent effect or reconcile the external state."],
        [condition |-> "Rapid fan-out",
          response |-> "Process bounded chunks. Check queue age and renewal lateness between chunks."],
        [condition |-> "Full active table",
          response |-> "Reject or defer new work explicitly. Preserve lookup for already settled requests."]>>]]
DocFleet ==
  [title |-> "One repository, ten hosts, a hundred agents",
    notes |-> <<"Proposed deployment. Ten hosts supervise up to ten logical agents each. An agent waiting on a provider, approval or dependency consumes no dedicated GPU or compiler slot. Size actual concurrency from measured CPU, memory, GPU and I/O capacity.",
      "Local page sharing stops at each machine. Cross-host transfer still needs authorization, transport, integrity checks and local storage.">>,
    where_bytes_still_move |-> [data_movement |-> <<[data |-> "Source snapshot",
          waste |-> "Clone and unpack per job.",
          target |-> "One authorized mirror and immutable snapshot per host. Use a private copy-on-write overlay or isolated worktree.",
          residual_cost |-> "First fetch, page faults, changed pages, local checkout metadata."],
        [data |-> "Compiler",
          waste |-> "Stage Cargo, rustc, rustdoc and libraries into every sandbox.",
          target |-> "Prepare a versioned image once. Verify it before publication, then mount read-only and pin while in use.",
          residual_cost |-> "Initial preparation, trusted validation, mounts and memory pressure."],
        [data |-> "Dependencies",
          waste |-> "Resolve and download identical crates across jobs.",
          target |-> "Immutable dependency sources keyed by lockfile and registry provenance. Preserve offline, locked builds.",
          residual_cost |-> "New versions, native libraries and target-specific work."],
        [data |-> "Compilation",
          waste |-> "Rebuild unchanged dependencies or identical candidates.",
          target |-> "Use eligible immutable action results and coalesce identical active builds. Keep writable target directories private.",
          residual_cost |-> "Candidate changes, nondeterminism and required clean rebuilds."],
        [data |-> "Search and symbols",
          waste |-> "Reparse whole files and repeat identical searches.",
          target |-> "Derive per-content symbol and dependency indexes. Index changed files and invalidated dependants.",
          residual_cost |-> "Parsing new bytes, graph updates and rare full rebuilds."],
        [data |-> "Model input",
          waste |-> "Resend transcripts and compiler logs.",
          target |-> "Stable prompt prefix, narrow source ranges and diagnostics with retrievable references.",
          residual_cost |-> "Actual provider request bytes, tokenization, model prefill and generation."],
        [data |-> "Evidence",
          waste |-> "Send complete logs through the queue, UI and model.",
          target |-> "Store one immutable artifact, then circulate a digest, excerpt, policy classification and cursor.",
          residual_cost |-> "Durable writes, authorized retrieval, retention and verification."]>>,
      notes |-> <<"Illustration / 2 GB cold source snapshot",
        "Simple multiplication for 100 agents across 10 hosts. A 90% reduction in raw base downloads is possible in this example. It excludes compression, patches, compiler outputs and verifier traffic.">>,
      items |-> <<"Per agent -- 200 GB",
        "Per host -- 20 GB">>],
    what_happens_when_two_agents_touch_the_same_files |-> [notes |-> <<"Both begin from the same immutable parent. Record predicted read and write sets to discourage avoidable overlap. These predictions help scheduling and never confer permission. An agent can edit only its private candidate. Two disjoint-looking diffs can still break the same interface.",
        "At integration, serialize the update per target reference. If candidate A lands first, candidate B now has an outdated base. Re-materialize B on the new base, recompute its tree, reconsider dependencies and rerun affected mandatory checks. Require fresh release evidence for the integrated tree. An overlap requiring judgment returns to the builder with the conflict and the smallest relevant context.">>],
    single_flight_execution |-> [notes |-> <<"An authorized action key names all eligible inputs. The first claimant becomes the producer under a lease. Other eligible requests subscribe. The producer can publish one immutable result after a successful fenced commit. If it disappears, a new producer receives a higher generation. A stale producer cannot overwrite that result. Cancelling one subscriber must not cancel shared work still needed by another.",
        "Use a bounded set of candidate hosts and compact locality hints. Wait for a local cache only when predicted time saved exceeds the extra queue delay. Evict unpinned objects by weighted benefit and capacity. Garbage collection must retain live leases, published receipts and rollback roots.">>,
      reuse |-> <<[class |-> "Immutable bytes",
          policy |-> "Reuse after digest and access checks. Retain a live reference during use."],
        [class |-> "Pure derived index",
          policy |-> "Reuse only for matching input digest, parser, schema and index configuration. Rebuild on incompatibility."],
        [class |-> "Build output",
          policy |-> "Require a complete declared input key and approved producer. Quarantine partial outputs."],
        [class |-> "Independent release check",
          policy |-> "Require the policy-mandated trust boundary and freshness. A builder's own cached success cannot count as independent evidence."],
        [class |-> "External effect",
          policy |-> "Reconcile by durable operation identity. A content cache never substitutes for a provider receipt."],
        [class |-> "Credentials, mutable workspace, confidential prompts",
          policy |-> "Keep within the authorized scope. Never share a live writable workspace or a credential-bearing client across tenants."]>>],
    trial |-> [hosts |-> 10,
      agents_per_host |-> 10,
      logical_agents |-> 100,
      measured |-> FALSE]]
DocTransport ==
  [title |-> "Where zero-copy access is useful",
    notes |-> <<"Use one versioned identity scheme for immutable artifacts. Choose the physical representation at each boundary according to the operation it serves. The scheduler should pass a small handle to a large object and never decode the object merely to decide where it goes.">>,
    formats |-> <<[boundary |-> "In-process scheduling",
        decision |-> "Fixed Rust values, indexes, generations and preallocated buffers",
        guardrail |-> "No serialization between functions. Avoid putting model text, file paths and JSON trees in hot arrays."],
      [boundary |-> "Existing Verified Factory shell",
        decision |-> "Keep the current 24-byte request and 20-byte response wire contracts.",
        guardrail |-> "Existing tests and clients rely on those layouts. Keep checks, reserved bits and version compatibility intact."],
      [boundary |-> "Future cross-process control",
        decision |-> "Evaluate a separate fixed-layout command version with explicit negotiation and authenticated transport.",
        guardrail |-> "The 16-byte lab frame is an experiment for four commands. Production grants also need scope, epoch, request identity and deadlines."],
      [boundary |-> "Immutable local indexes",
        decision |-> "Evaluate checked rkyv archives backed by pinned, read-only mappings.",
        guardrail |-> "Read selected fields without reconstructing an owned graph. Validate alignment, lengths, schema, architecture assumptions and archive integrity."],
      [boundary |-> "Owned variable-sized messages",
        decision |-> "Trial Postcard first against Prost and a fixed frame. Keep bincode 2.0.1 for compatibility studies only.",
        guardrail |-> "No second general binary codec is required up front. Include allocations, validation, compatibility, maintenance and bandwidth in selection."],
      [boundary |-> "Model, UI and public APIs",
        decision |-> "Retain required JSON, HTTP and event-stream contracts.",
        guardrail |-> "Translate once at the edge. Preserve partial frames, cancellations, permission checks and redaction."],
      [boundary |-> "Source, binaries and logs",
        decision |-> "Native immutable bytes with versioned BLAKE3 content identifiers.",
        guardrail |-> "Retain Git identities and external SHA-256 or signature contracts. Do not wrap every object in a generic serializer."],
      [boundary |-> "Durable records",
        decision |-> "Typed PostgreSQL rows with explicit schema migrations.",
        guardrail |-> "Preserve queryability, recovery, uniqueness constraints and transaction semantics."]>>,
    the_blake3_object_contract |-> [sequence |-> <<"Canonicalize. Version the domain and encoding. Hash a deterministic sequence of typed, length-delimited fields. For directory trees include ordered relative path bytes, entry type, relevant mode, approved symlink target where allowed and child content references. Reject duplicates, invalid paths and ambiguous encodings.",
        "Ingest. Stream bytes into a private temporary object while hashing. Verify the expected digest and length, then publish atomically. Preserve a mapping between the artifact and the Git commit and tree that produced it.",
        "Authorize. A digest identifies bytes. It grants no permission. Check tenant, repository, trust domain, policy and producer provenance on every logical access. Authenticate producer receipts independently.",
        "Pin. Hold a lease or immutable handle for the reader lifetime. Replace by publishing a new object. Never modify a file beneath a live mapping. Verify the cold transfer and maintain a trusted immutable store.",
        "Recover. Quarantine a mismatched object. Re-fetch from an authorized source or rebuild. Preserve the failed digest, affected attempts and recovery decision. Never turn a validation failure into a cache hit.">>,
      notes |-> <<"Action identity is broader than content identity. Bind the repository and base, candidate tree, dependency lock, compiler and system image, target triple, features, flags, approved environment, generator inputs, test manifest and policy version. Include declared external inputs. Disable reuse when relevant dependencies are unknown, time-dependent or mutable.">>],
    bincode_versus_rkyv |-> [notes |-> <<"Exclude bincode 3.0.0 because the published crate emits a compile error. A pinned bincode 2.0.1 compatibility test must state integer encoding, byte order, maximum length and trailing-byte policy. Evaluate checked rkyv 0.8.18 only on immutable, pinned, read-heavy local indexes. No measured winner.",
        "For a fair trial, test small commands, batched completion envelopes, diagnostics and a real symbol index separately. Measure cold load, repeated random field access, full traversal, encoded bytes, deserialization allocations, peak RSS, page faults and validation cost. Include schema mismatch and malformed input cases. Retain the simpler design when improvements fall within measurement noise.",
        "Scope of zero-copy. A worker can borrow validated data from immutable local pages. Fetching, decrypting, decompressing, writing a patch and moving input to a GPU still consume resources. Cross-host zero-copy is not an assumption of this design.">>],
    compatibility_and_trust |-> [notes |-> <<"Negotiate frame versions explicitly. Reject unknown flags, noncanonical encodings, overlong messages and invalid reserved fields before state mutation. Assign distinct identifiers to incompatible encodings. FNV and CRC can detect some corruption. Use authenticated transport for peer identity and message integrity. Keep the existing safe-Rust policy and evaluate any mapping abstraction before adoption.">>],
    verified_factory |-> [deployed_use_verified |-> FALSE,
      source |-> "rust/verified-factory/crates/shell/src/lib.rs",
      scope |-> "Verified Factory shell only",
      framing |-> "fixed_tcp_stream",
      version_field |-> "absent",
      byte_order |-> "little_endian",
      offsets |-> "zero_based_end_exclusive",
      checksum |-> "FNV-1a-32",
      request |-> [bytes |-> 24,
        fields |-> [magic_VF |-> <<0,
            2>>,
          opcode |-> <<2,
            3>>,
          reserved_a |-> <<3,
            4>>,
          tenant |-> <<4,
            6>>,
          slot |-> <<6,
            8>>,
          arg |-> <<8,
            16>>,
          reserved_b |-> <<16,
            20>>,
          checksum |-> <<20,
            24>>],
        commands |-> [Submit |-> [opcode |-> 0,
            slot |-> "zero_on_encode",
            arg |-> "idempotency_key"],
          Start |-> [opcode |-> 1,
            slot |-> "required",
            arg |-> "zero_on_encode"],
          Complete |-> [opcode |-> 2,
            slot |-> "required",
            arg |-> "fence"],
          Revoke |-> [opcode |-> 3,
            slot |-> "required",
            arg |-> "zero_on_encode"]]],
      response |-> [bytes |-> 20,
        fields |-> [magic_VF |-> <<0,
            2>>,
          status |-> <<2,
            3>>,
          deduplicated |-> <<3,
            4>>,
          slot |-> <<4,
            6>>,
          fence |-> <<6,
            14>>,
          reserved |-> <<14,
            16>>,
          checksum |-> <<16,
            20>>],
        codes |-> [Ok |-> 0,
          CapacityFull |-> 1,
          InvalidSlot |-> 2,
          TenantMismatch |-> 3,
          InvalidTransition |-> 4,
          StaleFence |-> 5,
          FenceExhausted |-> 6,
          BadFrame |-> 255],
        decoder_limitation |-> "Code 255 and a malformed response both return None."]],
    codec_decisions |-> [scheduler |-> "typed_in_memory",
      existing_shell |-> "keep_existing_24_20",
      provider_edge |-> "keep_negotiated_json_and_streams",
      new_owned_payload |-> "benchmark_postcard_first",
      shared_local_index |-> "evaluate_checked_rkyv_with_immutable_pins",
      bincode_3_0_0 |-> "reject_compile_error",
      bincode_2_0_1 |-> "compatibility_only_unmeasured",
      blake3 |-> "content_identity_only",
      performance_winner_established |-> FALSE],
    conformance |-> <<"Keep legacy TCP framing unversioned. Test split reads, coalesced frames and partial EOF with a completion witness.",
      "Canonical encoders clear unused fields. Legacy decoders ignore unused command arguments, treat nonzero success flags as true and ignore error payloads.",
      "Reconcile any uncertain write before retry. Distinguish status 255 from corrupt replies in a future decoder.",
      "WireOK checks only a proposed negotiated envelope. Never inject a version byte into the legacy stream.">>]
DocInference ==
  [title |-> "How the model enters the factory",
    notes |-> <<"Present. Scarlett already has a coding layer. The mounted controller prepares context and tools, Rig translates model traffic, and the tool runner executes approved actions. Keep Rig as the provider boundary. The factory owns task admission, permissions, verification and release.">>,
    model_routing_contract |-> [providers |-> <<[profile |-> "Local controller",
          usage |-> "Configure SCARLETT_TURN_PROVIDER_URL, SCARLETT_TURN_MODEL, optional SCARLETT_TURN_PROVIDER_KEY and SCARLETT_TURN_INSTRUCTIONS. The local witness uses Qwen3 1.7B at the loopback provider.",
          evidence |-> "A real request, persisted assistant response, matching selected model, and a tool request where expected. A model listing alone is readiness evidence."],
        [profile |-> "Assigned GPU lane",
          usage |-> "Reuse the trusted work binding for the 5090 or 3090 lane. Resolve credentials in the active scope at dispatch.",
          evidence |-> "Stored selection survives replay. An unavailable or unauthorized lane produces a visible failure or an explicitly allowed alternative."],
        [profile |-> "Escalation or Luna",
          usage |-> "For ambiguous contracts, repeated unresolved failures and high-impact review, use a separately configured capable route.",
          evidence |-> "Policy records reason, identity, cost reservation and result. Luna availability must be demonstrated before relying on it."],
        [profile |-> "Scripted provider",
          usage |-> "Deterministic replay, ordering checks and fault injection.",
          evidence |-> "Label the run and each phase as replay. A failed live request cannot become a passing live case through fallback."],
        [profile |-> "Independent reviewer",
          usage |-> "Use a separate reviewer configuration and bind verdicts to the reviewed digest.",
          evidence |-> "Record completed reviews, missing evidence and effective model identity. Distinct configured names alone cannot prove independent infrastructure."]>>,
      notes |-> <<"The local provider registry supplies metadata. It cannot run inference or authorize a model. A card with no usable model must preserve its intake revision, describe the missing setup and stop before a model-backed step.">>],
    minimal_harness |-> [notes |-> <<"Give the builder scoped search, range reads, a tracked-file patch tool, bounded checks and a request for review. A publish request is a proposal to the release service. Remove unnecessary tool definitions for each role. Keep task planning proportional to uncertainty. A small, well-specified edit can go directly to a builder. The verifier still evaluates the contract independently.">>,
      context |-> <<[block |-> "Stable prefix",
          include |-> "Role, policy version, action schemas and repository rules",
          reuse |-> "Preserve exact bytes for a compatible model, tokenizer, template and privacy scope."],
        [block |-> "Task",
          include |-> "Acceptance clauses, relevant dependency edges, current base and writable scope",
          reuse |-> "Invalidate on contract or base change."],
        [block |-> "Retrieved code",
          include |-> "Definitions, callers, interfaces and narrow source spans",
          reuse |-> "Deduplicate by revision, path and range. Re-read stale spans."],
        [block |-> "Working memory",
          include |-> "Current diff, outstanding decisions, tool calls and paired observations",
          reuse |-> "Compact at exchange boundaries. Checkpoint a durable event cursor."],
        [block |-> "Diagnostic",
          include |-> "Check ID, first actionable failure, source location, short excerpt and log handle",
          reuse |-> "Keep full evidence separately. Fetch larger excerpts only on demand."]>>],
    budgets_and_escalation |-> [notes |-> <<"The pinned controller uses 12 rounds, explicit approval and a 600-second turn timeout. The earlier patch limits estimated cumulative request input to 131,072 tokens using serialized bytes divided by three, rounded up. The PostgreSQL prompt projection reads the most recent 128 rows and includes up to 64 KiB starting at an exchange boundary. Preserve the full transcript for replay. These are independent guards. The byte estimate is unsuitable for financial settlement.",
        "The target budget belongs to the work item. Every attempt, retry, speculative branch, escalation and repair draws against that same ledger. Reserve the maximum approved spend and required resources atomically before a call. Reconcile actual provider usage once, release unused reservations and keep unknown charges pending. Persist remaining limits across suspension and restart. Cap input, output, elapsed time, tool count, concurrent attempts and spend separately.",
        "Illustration / six repair requests",
        "Six 12,000-token logs versus six 600-token excerpts. The potential saving is 68,400 input tokens before extra retrieval. Compare final success and total cost per accepted change.">>,
      items |-> <<"On an identical tree and identical diagnostic, stop repeating the same request. Classify the failure and retrieve missing evidence before another model call.",
        "On an infrastructure outage, retry the affected service within policy. Avoid paying a model to solve an unavailable database or toolchain.",
        "On ambiguous acceptance criteria, return to the contract owner. Keep protected holdout details away from the builder.",
        "On an exhausted budget, record a distinct terminal reason. A completed stream or approved tool cannot override exhaustion.",
        "Full logs -- 72,000",
        "Focused excerpts -- 3,600">>],
    routing_economics |-> [notes |-> <<"Use a fast route table on every decision and a slower evaluation loop over completed work. Filter by authority, allowed provider, capability, privacy and explicit selection first. Among permitted routes, compare expected total cost including fallback, verification and rework. For example, a local attempt costing one unit plus two for checks and a 60% chance of a ten-unit fallback costs nine units in expectation. A direct route costing eight wins if it meets the same quality floor. At 20% fallback, the local route costs five. Record unknown prices separately.">>],
    controller_limits |-> [rounds |-> 12,
      timeout_s |-> 600,
      estimated_cumulative_input_tokens |-> 131072,
      projection_rows |-> 128,
      projection_bytes |-> 65536,
      financial_settlement_by_estimate |-> FALSE]]
DocVerification ==
  [title |-> "What earns the right to publish",
    notes |-> <<"A builder can suggest changes and run diagnostics. A separate authority controls the contract, protected tests, evidence and permission to publish. Every required check must succeed against the exact integrated tree. A missing result is a blocking condition.">>,
    current_evidence_boundaries |-> [evidence_limits |-> <<[surface |-> "Web Settings review",
          available |-> "Deterministic review of selected Verified Factory files. Latest certificate is in memory.",
          conclusion |-> "An advisory verdict on that scope. HTTP 200 can include rejection. Inspect the certificate."],
        [surface |-> "Strict CLI review",
          available |-> "Nine specialist roles and a quorum judge. Required model review demands completed responses. Strict isolation checks compare configured model names.",
          conclusion |-> "A configured but unavailable reviewer must block approval. A scope digest and role count cannot prove a production build."],
        [surface |-> "Automated factory_publish",
          available |-> "Matching staged Git tree, active binding, configured branch and remote, approved call, unfiltered root package test and local receipt.",
          conclusion |-> "Constrained local branch publication with a trusted operator. No general protected-branch release guarantee."],
        [surface |-> "Interactive Git and GitHub",
          available |-> "Explicit user session operations. PR creation records intent, remote result, audit and subscription state.",
          conclusion |-> "Human-directed operation with a separate authorization boundary. Inspect unresolved outcomes before retrying."],
        [surface |-> "Production release service",
          available |-> "Proposed scoped, signed check receipts and a fenced destination update.",
          conclusion |-> "Eligible only after the complete mandatory manifest and release authority are verified."]>>],
    current_local_receipt |-> [notes |-> <<"The automated tool requires a successful unfiltered package test with a positive passed count, zero failed and zero ignored tests. A check-only build, a filter or a directory override cannot authorize publication. Any new patch invalidates the recorded test. The verifier writes a small regular file named for the staged Git tree into an absolute, operator-controlled directory outside the checkout.",
        "The local receipt rests on filesystem ownership. A production system must bind evidence to the actual test inventory, runner identity, policy digest, artifact digests and lease generation. Test output text alone is insufficient. A clean positive test count can still omit a required suite.">>,
      local_receipt |-> <<[field |-> "Policy and authority",
          constraint |-> "Policy is scarlett-cargo-v1. Approval must be true. Only the trusted verifier controls the receipt store."],
        [field |-> "Repository, branch, base and tree",
          constraint |-> "Match the mapped URL, approved destination, pinned revision and exact staged Git tree."],
        [field |-> "Package and counts",
          constraint |-> "Match the package and positive test count observed in the tool run, with zero failed and ignored tests."],
        [field |-> "Toolchain",
          constraint |-> "Match the expected value configured through SCARLETT_VERIFIED_TOOLCHAIN."],
        [field |-> "Storage and expiry",
          constraint |-> "SCARLETT_VERIFIED_RECEIPTS specifies the directory. Maximum file size is 16 KiB. Expiry must be in the future and at most one hour away. The fixture uses ten minutes."]>>],
    proposed_gate_sequence |-> [sequence |-> <<"Policy and scope. Check the changed-file list, protected trust paths, safety rules, manifest, ownership, exact parent and dependency changes.",
        "Fast feedback. Format and lint, type-check and run focused tests. Use quick failures to shorten repair time. Stop unrelated expensive work when its input is invalidated.",
        "Independent evaluation. Reconstruct the candidate from immutable inputs on a separately authorized runner. Check the protected baseline, all required suites, selected-versus-executed counts, environment and final tree.",
        "Risk-specific checks. Add conformance, mutation, fault injection, formal checks, performance tests or human approval according to a versioned policy fixed before generation.",
        "Receipts and verdict. Preserve failures, retries and skips. Bind every receipt to its check ID, inputs, policy, actual tool version, issuer, timestamps and log digest. A timeout, missing executable or unavailable mandatory artifact blocks acceptance.",
        "Publication. Check the latest cancellation state, approval, generation, expiry and remote head. Persist the intent, issue the expected-head update and record the observed provider result. Compare the published tree with the verified candidate.",
        "Postcondition. Confirm links between the publication, audit event and subscription. On ambiguous failure, reconcile with the remote before deciding whether an operation can be retried.">>],
    failure_classification |-> [failure_modes |-> <<[failure |-> "Candidate failed a deterministic check",
          response |-> "Return a bounded diagnostic to the builder. Require another complete verification pass after any edit."],
        [failure |-> "Missing tool, unavailable provider or invalid reviewer output",
          response |-> "Mark the dependency unsatisfied. Do not let a generated code change disguise an operational problem."],
        [failure |-> "No further verification pass available",
          response |-> "Stop editing. Retain the final checked tree and the failing evidence."],
        [failure |-> "Base moved or lease expired",
          response |-> "Reject the stale operation. Refresh the base or reassign the attempt and issue new evidence."],
        [failure |-> "PR succeeded, audit or subscription failed",
          response |-> "Reuse the stored identity and remote result. Reconcile by repository, branch, base and head. Complete local records once."],
        [failure |-> "Commit or push reports audit pending",
          response |-> "Inspect Git and repair the audit trail before retrying. Automatic repair of every manual operation remains open."],
        [failure |-> "Remote state unresolved",
          response |-> "Keep the attempt in reconciliation. Preserve the intent. Do not blindly repeat the provider write."]>>,
      notes |-> <<"An external service and PostgreSQL do not share an atomic transaction. Scarlett promises one logically committed effect per approved identity, backed by replay and reconciliation. It must surface uncertainty whenever that promise cannot yet be established.">>]]
DocFormal ==
  [title |-> "Connect the models to the Rust behavior",
    notes |-> <<"Prior lab. A two-generation publication model explored ten distinct states and 22 labeled edges, including self-loops. Veil independently reached ten states. Removing the test guard produced the same counterexample in both models, a build followed directly by publication. A separate Lean argument covered natural-number generations.",
      "What was proved. In the abstract model, every reachable published state has current-generation build and test evidence, and publication is terminal. The model assumes successful receipt creation, immutable generation identity and atomic transitions. Production Rust, PostgreSQL, distributed workers and Git still need a refinement argument.">>,
    proof_methods |-> <<[layer |-> "TLA+ and TLC",
        purpose |-> "Model grants, message reordering, lease loss, worker death, cancellation, rebase, replay and uncertain remote effects. State fairness assumptions separately.",
        evidence |-> "Model revision, configuration, state count, traces, liveness scope and counterexample seed."],
      [layer |-> "Quint",
        purpose |-> "Maintain executable lease and control-plane specifications in the existing Verified Factory workspace.",
        evidence |-> "Checked invariant, model parameters, generated action sequences and differential test results."],
      [layer |-> "Veil",
        purpose |-> "Check reachable states and inductive safety obligations. Require proof reconstruction when claimed.",
        evidence |-> "Goal list, tool versions, trust configuration, solver output and rejected mutations."],
      [layer |-> "Lean",
        purpose |-> "Prove stale generation exclusion, receipt scope and publication preconditions over unbounded abstract generations.",
        evidence |-> "Theorem statement, assumptions, checked dependencies and a versioned relation to runtime fields."],
      [layer |-> "Rust conformance",
        purpose |-> "Replay the same action traces, including disabled actions, and compare decisions, effects and terminal states.",
        evidence |-> "Exact input trace, command bytes, output, invariant checks and first divergence."],
      [layer |-> "Kani, Flux, Verus and mutation tools",
        purpose |-> "Apply bounded playback, refinements and selected proofs to small pure functions. Test that removing a guard causes failure.",
        evidence |-> "Coverage boundaries, unwind limits, unresolved obligations, surviving mutants and reasons for exclusions."],
      [layer |-> "Real adapters",
        purpose |-> "Exercise PostgreSQL locking, commit loss, process termination, stream interruption, Git movement and disk failures.",
        evidence |-> "Reproduction instructions, durable state before and after, and cleanup evidence."]>>,
    invariants_that_cross_every_layer |-> [items |-> <<"At most one current generation can settle a logical attempt. A replaced writer cannot grant or publish.",
        "Available, reserved and spent credits reconcile with the configured capacity. No reservation settles twice. Unknown usage remains visible.",
        "A workflow dependency releases exactly once. A node cannot become ready with an unmet mandatory dependency.",
        "A publication must reference the current candidate and every mandatory receipt for that candidate. A change of input invalidates incompatible evidence.",
        "Replayed approvals preserve the exact tool call, arguments, scope and policy. An old approval cannot be transferred to a new action.",
        "A committed result survives restart. Effect delivery may repeat, while its logical result remains unique.",
        "With a live eligible worker, an available budget and the stated fairness assumptions, queued work eventually receives a grant or an explicit terminal reason.">>],
    deterministic_simulation_contract |-> [notes |-> <<"Drive time, random choices, network delivery, database responses and worker completion order from a saved seed. Simulate lost wakeups, lease expiry while blocked, duplicate acknowledgments, partial uploads and delayed old-generation results. Minimize failures into a trace, add the trace to the corpus and replay against both the reference transition and the real adapter. A safety failure blocks release regardless of speed.">>]]
DocBenchmarks ==
  [title |-> "What has actually been measured",
    notes |-> <<"Prior lab. The local benchmark machine reported AMD EPYC 9V74, four CPUs of quota and 16 GiB of memory. Codec and lookup experiments used optimized Rust 1.97.1 binaries pinned to one logical CPU. The sandbox fixture used a debug integration-test executable. Do not compare these as interchangeable workload measures.">>,
    sandbox_throughput |-> [notes |-> <<"Each configuration completed 16 jobs per concurrency level. Warmups and one-time image setup were excluded. These are 2.48x and 2.90x gains on a setup-heavy fixture. All 35 sandbox cases passed in that image experiment.",
        "The selected compiler files totaled 699,811,971 bytes, approximately 667.4 MiB across 146 regular files on the measured host. At one invocation each, 100 agents would request approximately 65.2 GiB of logical copies. Physical traffic depends on caching and filesystem support. Three separate recursive-copy probes during an active build took 4.625, 0.543 and 0.832 seconds. They excluded process launch, compilation and teardown.">>,
      jobs_per_second |-> <<[concurrent |-> 1,
          copy |-> "1.45",
          shared |-> "3.592"],
        [concurrent |-> 4,
          copy |-> "2.524",
          shared |-> "7.323"]>>],
    four_command_serialization_benchmark |-> [notes |-> <<"The test encoded and decoded an even mix of submit, start, complete and revoke commands. Each trial used 64 passes over 4,096 generated commands. The table reports medians of 14 trial means in nanoseconds per round trip and average bytes. It does not report individual operation p99 latency.",
        "The fastest prototype omitted the application checksum. The existing checked frame beat both compact checked variants. Protobuf and Postcard used fewer bytes. The prototype cannot carry a production artifact receipt. Bincode and rkyv were absent from this comparison. Saving 35 ns at one million messages per second saves approximately 0.035 CPU cores in that isolated loop.">>,
      serialization |-> <<[encoding |-> "Fixed v2 prototype, no application checksum",
          small_ns |-> "4.62",
          wide_ns |-> "4.04",
          bytes_small |-> 16,
          bytes_wide |-> 16],
        [encoding |-> "Existing VF request with FNV",
          small_ns |-> "19.99",
          wide_ns |-> "18.44",
          bytes_small |-> 24,
          bytes_wide |-> 24],
        [encoding |-> "Compact with FNV",
          small_ns |-> "28.59",
          wide_ns |-> "27.62",
          bytes_small |-> 20,
          bytes_wide |-> 20],
        [encoding |-> "Compact with CRC32C",
          small_ns |-> "24.59",
          wide_ns |-> "23.01",
          bytes_small |-> 20,
          bytes_wide |-> 20],
        [encoding |-> "Prost 0.14.6 / Protobuf",
          small_ns |-> "39.98",
          wide_ns |-> "39.78",
          bytes_small |-> "7.09",
          bytes_wide |-> "10.85"],
        [encoding |-> "Serde / Postcard 1.2",
          small_ns |-> "22.79",
          wide_ns |-> "25.61",
          bytes_small |-> "5.12",
          bytes_wide |-> "8.88"],
        [encoding |-> "Serde / JSON",
          small_ns |-> "207.58",
          wide_ns |-> "206.14",
          bytes_small |-> "39.6",
          bytes_wide |-> "47.43"]>>],
    duplicate_detection |-> [lookup |-> <<[slots |-> 16,
          linear_ns |-> "8.92",
          sorted_ns |-> "10.66",
          interpretation |-> "The scan won on the smallest table."],
        [slots |-> 256,
          linear_ns |-> "54.41",
          sorted_ns |-> "35.22",
          interpretation |-> "The index becomes interesting."],
        [slots |-> 4096,
          linear_ns |-> "809.12",
          sorted_ns |-> "41.69",
          interpretation |-> "About 19.4x faster lookup in a frozen table."]>>,
      notes |-> <<"Six trials used 32,768 lookups each. The side index excluded creation, updates, eviction, persistence and contention. Before using it in the scheduler, measure insert, revoke, settle, duplicate replay and reclaim together. Verify that each lookup returns the same tenant-scoped reply after slot reuse.">>],
    a_measured_end_to_end_trace |-> [notes |-> <<"2fb6542d / 29.721 seconds / single local run",
        "Intervals are disjoint and rounded. Automation included 2.87 seconds to the first approval offer and driver checks, 0.18 seconds through test approval, 1.11 seconds to precheck, 0.58 seconds for independent precheck and 0.52 seconds through closure. The tool reported 959 ms internally.",
        "A later integration based on 900159c4 took 25.108 seconds overall and 8.198 seconds for automation through closure. Its automation phase was slower even though the whole run finished sooner. That is why the factory must report phases separately. Neither sample demonstrates a sustained speedup. The final merge preserved another upstream change with an identical patch. The combined tree and subsequent 18 commits were not rerun as part of this document.">>,
      hybrid_samples |-> <<[base |-> "2fb6542d",
          total_s |-> "29.721",
          proposal_s |-> "14.83",
          setup_s |-> 4,
          automation_s |-> "5.26",
          recovery_s |-> "5.63"],
        [base |-> "900159c4",
          total_s |-> "25.108",
          automation_s |-> "8.198"]>>]]
DocMetrics ==
  [title |-> "Measure useful throughput",
    notes |-> <<"The primary engineering metric is independently verified, integrated changes per wall-clock hour for a fixed workload mix. Count a unique target update once. Report the fraction that subsequently meets its product objective. Track throughput and correctness together.">>,
    definitions |-> <<[metric |-> "Verified changes per hour",
        definition |-> "Unique accepted integrations divided by elapsed hours, including queueing and retries.",
        usage |-> "Compare like-for-like risk and task classes. Separate verification-only and integration outcomes."],
      [metric |-> "On-time acceptance",
        definition |-> "Work items meeting the contract and deadline divided by all eligible arrivals in the cohort.",
        usage |-> "Count unresolved and dropped work. Avoid measuring only completed jobs."],
      [metric |-> "Time to grant",
        definition |-> "Work becomes eligible through durable worker acceptance. Report p50, p95 and p99.",
        usage |-> "Split dispatch wait, claim transaction, network delivery and worker admission."],
      [metric |-> "Useful model cost",
        definition |-> "Total spend across attempts, retries, review and escalation divided by accepted changes.",
        usage |-> "Attribute rejected work to its cohort. Show unknown usage and unpaid reservations separately."],
      [metric |-> "Token economy",
        definition |-> "Uncached input, cached input and output tokens per accepted change.",
        usage |-> "Record model and template. Keep estimated tokens separate from provider acknowledgments."],
      [metric |-> "Verification amplification",
        definition |-> "Total check CPU seconds, including retries, divided by accepted changes.",
        usage |-> "Investigate repetitive failures before changing required coverage."],
      [metric |-> "Cache benefit",
        definition |-> "Bytes avoided, net time saved, useful hit ratio and rejected stale hits by artifact type.",
        usage |-> "Subtract hashing, fetch, validation, eviction and repair overhead."],
      [metric |-> "Reliability",
        definition |-> "Lease expiry, lost wake recovery, duplicate effects, escaped defects, rollback and reconciliation age.",
        usage |-> "Any stale publication or evidence bypass immediately stops promotion."],
      [metric |-> "Host saturation",
        definition |-> "CPU, memory, GPU queue, compiler slots, thread count, database wait, WAL flush, network and disk.",
        usage |-> "Locate the limiting resource before increasing concurrency."]>>,
    proposed_performance_contract |-> [notes |-> <<"These are trial targets. Validate that the durability floor allows the dispatch target. Record release flags, CPU model and quota, memory, database placement, provider capacity, cache warmth, workload seed and revision for every comparison. Use monotonic clocks within a process and bounded clock error across hosts.">>],
    benchmark_schedule |-> [sequence |-> <<"Correctness baseline. Freeze the trace, risk mix, test manifest, models, retry policy and resource limits. Decide the adoption margin, sample count, acceptable regressions and rollback rule before collecting results.",
        "Isolate orchestration. Replay fixed provider events with one, eight, 32 and 100 logical agents. Compare the incumbent, commit-triggered wakes alone, batching alone and both. Test quiet periods and bursts. The current dispatcher already has notifications, so measure the incremental coverage of committed events.",
        "Stress admission. Release 100 completions and then 1,000 newly eligible checks. Lose notifications, fill queues, kill a writer, replace a worker and advance the target base. Account for every input and confirm renewal fairness.",
        "Test real throughput. Repeat with live inference, fixed provider budgets and independent clean checks. Separate cold and warm trials. Increase offered load past saturation and chart backlog recovery. Report uncertainty and per-host skew.",
        "Tune the release binary. Compare default release, ThinLTO, codegen-unit choices and profile-guided optimization with separate training and evaluation traces. Measure binary size, build time and tail latency. Consider affinity, per-core partitions, SIMD and NUMA placement only where profiling justifies them.">>],
    operator_dashboard |-> [notes |-> <<"The first view should show queue age by lane, eligible versus blocked work, verified integrations per hour, rework, budget remaining and unresolved external effects. A task view should expose the identity chain from contract through deployment, including every skipped or failed check. A worker view should distinguish time waiting for model capacity from time spent executing. Keep source, secrets, full prompts and high-cardinality IDs out of metric labels.",
        "Use a slow control loop for policy tuning. Require adequate samples, high and low thresholds, small adjustments and a cooldown. Freeze tuning on incomplete telemetry. If verification backs up, reduce speculative builder admissions. If workers are idle with ready work, inspect eligibility and claims before buying more GPUs.">>]]
DocRollout ==
  [title |-> "Replace one decision path at a time",
    notes |-> <<"Proposed sequence. Preserve the working application while reducing repeated work. Every stage has a fallback, an observable win and a condition for removal of the old path.">>,
    where_to_cut_duplication |-> [consolidation |-> <<[seam |-> "turn/controller_turn.rs, turn/turn_loop.rs and turn/responses_tool_loop.rs",
          owner |-> "A common transition function with provider, streaming and storage adapters",
          preserve |-> "Correct ordering across streaming, parked approvals, denial, retry, cancellation and terminal reasons."],
        [seam |-> "providers/ and turn/rig_http.rs",
          owner |-> "Provider gateway with connection pools scoped to endpoint, credential, policy and tenant",
          preserve |-> "Header isolation, usage attribution, time to first token, cancellation and response redaction."],
        [seam |-> "turn/sandbox_tool_runner.rs and sandbox/supervisor.rs",
          owner |-> "One bounded supervisor service per host",
          preserve |-> "Per-job worktree, limits, process-group cleanup and a distinct cancellation token."],
        [seam |-> "scarlett-server/src/api/factory-controller-turn.rs and turn_pg/sink.rs",
          owner |-> "Async turn orchestration and a fenced transcript writer",
          preserve |-> "Acknowledgment after durable commit, no unbounded buffering, no blocked event-loop thread."],
        [seam |-> "dispatcher/ and the Verified Factory engine",
          owner |-> "Production adapter plus a pure decision core validated by differential replay",
          preserve |-> "Existing ownership rules, interactive ordering, settlement and lost-wake recovery."],
        [seam |-> "Session Git, automated publication and provider integration",
          owner |-> "One intent and receipt model with separate explicit policies for manual and automated writes",
          preserve |-> "Existing session authority, base and tree checks, remote reconciliation and audit."],
        [seam |-> "Parity scripts, smoke helpers and operator orchestration",
          owner |-> "One maintained Rust acceptance driver with thin launchers",
          preserve |-> "Reproducible fixtures, independent negative controls, cleanup and archived trace comparison."]>>],
    deployment_and_migration |-> [notes |-> <<"Add nullable identity links and scoped unique constraints first. Backfill old success flags as legacy observations with unknown evidence. Build an audit-only projection and compare decisions before switching writes. Keep one authoritative effect writer throughout. Exercise database restore and rollback on isolated infrastructure. Remove compatibility adapters only when callers are inventoried, fixtures match, replacement metrics hold and rollback no longer depends on them.",
        "First implementation choice. Start with the compiler image and lazy sandbox admission. The laboratory has evidence for this change, and it sits below the public API. Keep a per-job staging fallback for an explicitly selected legacy mode. A corrupt configured image must fail verification before execution.">>]]
DocSelfReview ==
  [title |-> "Let Scarlett improve Scarlett",
    notes |-> <<"Treat a proposed scheduler, harness or verification change as a normal factory work item. The running trusted version remains responsible for evaluating its successor. The candidate can improve implementation and propose tests. It cannot alter the evaluator that decides whether that same change ships.">>,
    items |-> <<"Trusted incumbent -- Controls judgment. Owns the immutable workload, private holdouts, acceptance criteria, policy versions, release credentials, baseline binary and rollback procedure.",
      "Candidate -- Produces evidence. Changes permitted paths in an isolated tree, returns an explanation and tests, and emits a decision trace. It receives only the diagnostic detail allowed by policy.">>,
    promotion_procedure |-> [sequence |-> <<"Register a measurable claim such as reducing warm dispatch p99 without increasing stale grants or verifier backlog. Assign a baseline, target, cost ceiling and trial window.",
        "Freeze the evaluator and protected paths. Changes to release policy or proof assumptions require a separate authorized work item reviewed against the prior policy.",
        "Generate a scoped candidate and run ordinary checks plus the relevant formal, fault and performance tests. Store failing seeds and disqualifying observations.",
        "Feed identical events to both schedulers. The incumbent alone issues external effects. Compare decisions exactly when ordering is fixed, otherwise compare legal transitions, fairness and resource bounds.",
        "Approve a limited live cohort with one owner per partition. Stop new grants to a regressing version, drain or expire outstanding attempts and reconcile remote writes before restoring the prior owner.",
        "Close the observation window with a confirmed, partial, refuted or inconclusive verdict. Keep pending cases visible. Publish the measured benefit and its uncertainty alongside the candidate and evaluator IDs.">>],
    generated_rust_quality_standard |-> [items |-> <<"Prefer explicit state machines, small typed records, checked arithmetic and bounded collections. Declare capacity and overflow behavior.",
        "Keep I/O, clocks, randomness and credential access outside deterministic transitions. Inject them through testable adapters.",
        "Treat cancellation as an input with observable cleanup. Track tasks, supervise failures and bound process output and deadlines.",
        "Check boundary conditions, invariants and negative cases. Every bug fix contributes a minimized regression fixture.",
        "Preserve safe Rust restrictions. Treat new unsafe dependencies, mandatory-check changes and new trust boundaries as separate review decisions.",
        "Require evidence for performance claims. Record allocations, throughput, latency, cost and a counterexample that would invalidate the proposed improvement.">>]]
DocRunbook ==
  [title |-> "Run the known-good evaluation",
    notes |-> <<"Historical acceptance kit. Use the previously delivered Scarlett-Patched-Kit.zip for the reproducible fixture at 2fb6542d. This specification is a standalone specification. It does not ship source, models, credentials or a live database. The kit predates f84e2533. Never replace its source or reuse its recorded pass as proof of a newer build.">>,
    prepare_a_private_machine |-> [notes |-> <<"Use an unprivileged account on a private x86-64 Linux host. The reference setup used Debian 13, a short absolute path without spaces, roughly 30 GiB of free space, PostgreSQL 17 with pgvector, GCC, Bubblewrap and Rust 1.97.1. The host must support the required user namespaces. The Debian wrapper supplies the compiler path only inside the evaluation process.",
        "Install Git, Bash, curl, jq, tar, gzip, SHA-256 tools, OpenSSL headers, pkg-config, the C/C++ toolchain, util-linux, systemd-socket-activate, PostgreSQL client and server tools, and rustup. Install the wasm32-unknown-unknown Rust target, Dioxus CLI 0.7.10 and wasm-bindgen CLI 0.2.130. Compare the transfer archive against an independently obtained checksum and check the internal SHA256SUMS manifest before running anything. The manifest detects accidental changes relative to itself; it does not authenticate the package or establish provenance. A fresh build needs dependency registry access or a complete cache.">>],
    supply_real_inference |-> [notes |-> <<"Use a trusted llama.cpp server and Qwen3-1.7B Q8_0 weights. Bind it to loopback port 11001, expose the alias qwen3-1.7b and use the server settings recorded in the kit. The earlier evaluation used a 16,384-token context, one parallel slot, four CPU threads, temperature zero, reasoning off and the Jinja template. Verify weights against the publisher. The server and weights are separate from the kit.">>,
      services |-> <<[service |-> "Qwen provider",
          port |-> 11001,
          role |-> "OpenAI-compatible local inference"],
        [service |-> "Evaluation app and Dioxus",
          port |-> 4220,
          role |-> "User-facing service at /dioxus/"],
        [service |-> "Evaluation PostgreSQL",
          port |-> 55983,
          role |-> "Persistent private evaluation state"],
        [service |-> "Change lab app",
          port |-> 4218,
          role |-> "Disposable isolated acceptance case"],
        [service |-> "Change lab PostgreSQL",
          port |-> 55981,
          role |-> "Fresh project, run and transcript records"],
        [service |-> "Loopback Git",
          port |-> 45731,
          role |-> "Trusted fixture repository and branch only"]>>],
    use_the_kit_entry_points |-> [notes |-> <<"The following names identify existing operator commands in the earlier transfer kit. Run them from its extracted directory in order. Stop on the first unexpected failure.",
        "For the newer repository checkout, the checked-in witness is scripts/verified-one.sh with scripts/with-compiler.sh. The kit launcher is an external operator helper. A future unified Rust acceptance command is a deliverable of M1.">>,
      operations |-> <<[entrypoint |-> "bash scarlett.sh doctor",
          expected |-> "Toolchain, utilities, PostgreSQL tools and model listing are available."],
        [entrypoint |-> "bash scarlett.sh build",
          expected |-> "Pinned source checksums pass. Native binaries, CLI, helpers and the web UI build."],
        [entrypoint |-> "bash scarlett.sh final",
          expected |-> "Starts the local service, requires a real model-requested tool call, then runs the hybrid change witness. Require exit zero and both positive results."],
        [entrypoint |-> "bash scarlett.sh reject",
          expected |-> "A deliberately incorrect tree receipt produces a terminal error and no branch. A failure earlier in the run does not qualify."],
        [entrypoint |-> "bash scarlett.sh smoke",
          expected |-> "Exercises API and review telemetry on the disposable service."],
        [entrypoint |-> "bash scarlett.sh tests",
          expected |-> "Runs additional selected Rust, database, replay, simulation and sandbox checks. Record skipped cases."],
        [entrypoint |-> "bash check-evidence.sh",
          expected |-> "Independently checks the archive, parent and published test from fresh directories. It performs no inference."],
        [entrypoint |-> "bash scarlett.sh down",
          expected |-> "Stops the evaluation app and database. Stop the model separately. Retain private state for a planned restart."]>>],
    inspect_the_evidence |-> [notes |-> <<"The known fixture starts with subtraction. The unchanged adds_pair test must fail on the parent. Qwen supplies an addition expression through the controller. The driver constructs the patch and switches to a scripted provider for read, apply, test and publish requests. It compares exact arguments before approval. The sandbox runs Cargo. A separate clone independently applies the patch, compares Git trees, checks the protected test, reruns the package and issues a short-lived receipt.",
        "After publication, verify the intended branch, parent, committed tree and unchanged protected test. Compare canonical session messages before and after restart. Replay the same request and require one decision and one pending start. A fresh clone must pass the test.",
        "A fresh run can produce different commit IDs. Compare the relationships and the test result. Keep witness directories, keys, private clusters and raw model traffic off the transfer media. Never execute an arbitrary untrusted checkout through the fixture's host-side verifier.">>,
      fixture |-> <<[identity |-> "Source revision",
          value |-> "2fb6542d"],
        [identity |-> "Fixture parent",
          value |-> "a3c239b13bbc043ff38346ce95d0aacb9f876d63"],
        [identity |-> "Verified Git tree",
          value |-> "19fdc4881c1be6df7a80e91a574acb42ab612951"],
        [identity |-> "Published fixture commit",
          value |-> "4d116838532b86a923701b4e65a639deb35550b8"],
        [identity |-> "Fixture destination",
          value |-> "scarlett/verified on the disposable local remote"],
        [identity |-> "Earlier test inventory",
          value |-> "111 selected Rust cases including the opt-in Rig test, 51 HTTP checks and a separate review telemetry check."]>>],
    configuration_and_diagnosis |-> [diagnostics |-> <<[setting |-> "DATABASE_URL and FACTORY_CREDENTIAL_ENCRYPTION_KEY",
          rule |-> "Point at the intended isolated cluster and retain the stable key with its database. Never put a secret into this document or a fixture log."],
        [setting |-> "SCARLETT_DB_CONNECTIONS",
          rule |-> "Default 4, supported range 4-256. Budget total connections across processes. Checkout admission leaves a pool slot free and caps concurrent leases at 32."],
        [setting |-> "SCARLETT_RUN_SLOTS and SCARLETT_INTERACTIVE_SLOTS",
          rule |-> "Defaults 8 and 2 respectively, each configurable from 1-256. These are slot controls. They do not provision compute capacity."],
        [setting |-> "SCARLETT_VERIFICATION_ROOT and SCARLETT_VERIFICATION_CLI",
          rule |-> "Point at the corresponding workspace and matching CLI executable. A disabled Settings review needs both."],
        [setting |-> "SCARLETT_SANDBOX_WORKTREE and SCARLETT_SANDBOX_TEMP",
          rule |-> "Require isolated allowed roots. Verify the compiler, sandbox and tool arguments separately from HTTP health."],
        [setting |-> "SCARLETT_LOCAL_REPOSITORY_MAP",
          rule |-> "Bind the authorized project and repository to the pinned revision and destination. Do not accept a model-supplied arbitrary remote."],
        [setting |-> "Review CLI timeouts",
          rule |-> "Scheduled gate deadline 900 seconds, five-second kill grace, bounded 4 KiB tail per stream. Retain full evidence separately under the production policy."],
        [setting |-> "Missing comparison base",
          rule |-> "Fetch the intended base. Request scope=uncommitted only when comparing local edits deliberately."],
        [setting |-> "Healthy app, no inference",
          rule |-> "Inspect the selected lane, active credentials, model alias and provider response. A catalog entry or readiness response cannot stand in for a live turn."],
        [setting |-> "Compiler or namespace failure",
          rule |-> "Inspect allowed roots, linker path and namespace support. Restore isolation before resuming. Never bypass the sandbox to obtain a green result."]>>]]
DocAcceptance ==
  [title |-> "Define failure before optimizing",
    notes |-> <<"These are required cases for the target architecture. The historical witness covers a subset. Archive the exact source revision, input, model, toolchain, policy, event trace and final state for each case.",
      "Definition of done. A release has a traceable contract, an exact candidate, all mandatory independent evidence, a valid release decision and a reconciled destination. A performance claim additionally needs a reproducible comparison and a recorded outcome window.">>]
DocEndpoints ==
  [title |-> "What an operator can call",
    notes |-> <<"Appendix A / Endpoint registry",
      "The implementation registry's shipped TLA+ catalog records 548 generated base declarations, 7 conditional GitLab declarations and 4 wrapper checks (559 declarations total); GET /web/jira/status was retired with the Jira integration in 1f953cc9. The cleaned v4 contract expands these to 563 operations, 562 live and one retired. Route registration, a mounted handler, availability in a deployment and successful execution are separate facts.">>,
    inventory |-> <<[type |-> "Generated entries",
        count |-> 548,
        scope |-> "Generated base declarations; the TLA+ catalog also records 7 conditional GitLab declarations and 4 wrapper checks."],
      [type |-> "Wrapper checks",
        count |-> 4,
        scope |-> "Readiness, two verification operations and source-control catalog."],
      [type |-> "Prior HTTP checks",
        count |-> 51,
        scope |-> "Selected local checks passed in a previous release. Other methods and modes require separate evidence."]>>,
    minimum_path_through_the_service |-> [smoke_path |-> <<[operation |-> "Process and dispatcher",
          endpoints |-> "GET /health, GET /ready",
          evidence |-> "Check the process and the dispatcher separately. Repeat after a shutdown signal."],
        [operation |-> "Project and card",
          endpoints |-> "POST /web/factory/projects, POST /web/factory/projects/:id/work-items",
          evidence |-> "Created project, card identity, revision and board."],
        [operation |-> "Start work",
          endpoints |-> "POST /web/factory/projects/:id/work-items/:workItemId/automation-runs",
          evidence |-> "Stable request ID, committed or replayed result, scoped decision."],
        [operation |-> "Approve intent",
          endpoints |-> "POST /web/factory/projects/:id/decisions/:decisionId/approve",
          evidence |-> "One approved start and one active run binding."],
        [operation |-> "Live session",
          endpoints |-> "POST /api/agent-controller/:controllerId/sessions",
          evidence |-> "Controller, session, resource and thread agree."],
        [operation |-> "Model request",
          endpoints |-> "POST /api/agent-controller/:controllerId/sessions/:sessionId/messages",
          evidence |-> "Live model response linked to the expected thread."],
        [operation |-> "Observe and approve tools",
          endpoints |-> "GET .../sessions/:sessionId/stream, POST .../sessions/:sessionId/tool-approval",
          evidence |-> "Compare call ID and exact arguments before approval. Require a matching observation."],
        [operation |-> "Transcript",
          endpoints |-> "GET .../sessions/:sessionId/threads/:threadId/messages",
          evidence |-> "Compare canonical persisted messages before and after restart."],
        [operation |-> "Inspect the change",
          endpoints |-> "GET /web/workspace/changes, GET /web/workspace/changes/patches",
          evidence |-> "Scope, resolved base and head, and a real error for an unavailable comparison."],
        [operation |-> "Advisory review",
          endpoints |-> "GET /web/verification, POST /web/verification/review",
          evidence |-> "Read the verdict even on HTTP 200. Busy, unconfigured and CLI failures are distinct responses."],
        [operation |-> "Manual Git",
          endpoints |-> "POST /web/github/projects/:id/commit, POST /web/github/projects/:id/push, POST /web/github/projects/:id/pr",
          evidence |-> "Owned session, explicit authority, remote outcome and audit. These are separate from the automated publish tool."],
        [operation |-> "Telemetry",
          endpoints |-> "GET /api/observability/capabilities",
          evidence |-> "Discover supported reads. Confirm a real review produces trace, duration, log and verdict records when configured."]>>,
      notes |-> <<"The ellipsis above stands for the agent-controller prefix. The complete names appear below. Treat all writes as scoped operations on an authorized evaluation instance. This document makes no network calls.">>],
    complete_declaration_index |-> [notes |-> <<
      "ALL is a registry wildcard. Colon-prefixed segments are parameters. The GitLab group requires its integration. The index may omit separately mounted routes and does not guarantee that a provider is configured.">>,
      wrapper |-> [
        GET |-> <<
            "/ready",
            "/web/verification",
            "/web/factory/projects/:id/source-control-catalog"
          >>,
        POST |-> <<
            "/web/verification/review"
          >>
      ],
      base |-> [
        ALL |-> <<
            "/api/mcp",
            "/api/mcp/:serverId/mcp",
            "/api/mcp/:serverId/sse"
          >>,
        DELETE |-> <<
            "/api/agent-controller/:controllerId/sessions/:sessionId/goal",
            "/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId",
            "/api/agents/:agentId/threads/:threadId/objective",
            "/api/datasets/:datasetId",
            "/api/datasets/:datasetId/experiments/:experimentId",
            "/api/datasets/:datasetId/items/:itemId",
            "/api/datasets/:datasetId/items/:itemId/purge",
            "/api/datasets/:datasetId/items/batch",
            "/api/experiments/:experimentId",
            "/api/memory/threads/:threadId",
            "/api/observability/feedback",
            "/api/observability/scores",
            "/api/schedules/:scheduleId",
            "/api/stored/agents/:agentId/versions/:versionId",
            "/api/stored/agents/:storedAgentId",
            "/api/stored/agents/:storedAgentId/favorite",
            "/api/stored/mcp-clients/:mcpClientId/versions/:versionId",
            "/api/stored/mcp-clients/:storedMCPClientId",
            "/api/stored/prompt-blocks/:promptBlockId/versions/:versionId",
            "/api/stored/prompt-blocks/:storedPromptBlockId",
            "/api/stored/scorers/:scorerId/versions/:versionId",
            "/api/stored/scorers/:storedScorerId",
            "/api/stored/skills/:storedSkillId",
            "/api/stored/skills/:storedSkillId/favorite",
            "/api/stored/workflows/:dynamicWorkflowId",
            "/api/stored/workspaces/:storedWorkspaceId",
            "/api/tool-providers/:providerId/connections/:connectionId",
            "/api/v1/conversations/:conversationId",
            "/api/v1/responses/:responseId",
            "/api/vector/:vectorName/indexes/:indexName",
            "/api/workflows/:workflowId/runs/:runId",
            "/web/config/custom-providers/:id",
            "/web/config/providers/:provider/key",
            "/web/config/providers/:provider/oauth",
            "/web/config/providers/:provider/oauth/session/:sessionId",
            "/web/factory/projects/:id",
            "/web/factory/projects/:id/boards/:boardKey",
            "/web/factory/projects/:id/intake-routes/:routeId",
            "/web/factory/projects/:id/repositories/:projectRepositoryId",
            "/web/factory/projects/:id/sandbox-envs/:name",
            "/web/factory/projects/:id/skills/:name",
            "/web/factory/projects/:id/source-control-connections/:connectionId",
            "/web/factory/work-items/:id",
            "/web/github/pat",
            "/web/intake/bindings",
            "/web/user-sessions/:sessionId"
          >>,
        GET |-> <<
            "/.well-known/oauth-protected-resource",
            "/.well-known/oauth-protected-resource/api/mcp",
            "/api",
            "/api/.well-known/:agentId/agent-card.json",
            "/api/agent-builder",
            "/api/agent-builder/:actionId",
            "/api/agent-builder/:actionId/runs",
            "/api/agent-builder/:actionId/runs/:runId",
            "/api/agent-controller",
            "/api/agent-controller/:controllerId/active-runs",
            "/api/agent-controller/:controllerId/models",
            "/api/agent-controller/:controllerId/modes",
            "/api/agent-controller/:controllerId/sessions/:sessionId",
            "/api/agent-controller/:controllerId/sessions/:sessionId/goal",
            "/api/agent-controller/:controllerId/sessions/:sessionId/om",
            "/api/agent-controller/:controllerId/sessions/:sessionId/permissions",
            "/api/agent-controller/:controllerId/sessions/:sessionId/resources",
            "/api/agent-controller/:controllerId/sessions/:sessionId/stream",
            "/api/agent-controller/:controllerId/sessions/:sessionId/threads",
            "/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId/messages",
            "/api/agent-controller/:controllerId/workspace",
            "/api/agents",
            "/api/agents/:agentId",
            "/api/agents/:agentId/browser/session",
            "/api/agents/:agentId/plans/file",
            "/api/agents/:agentId/skills/:skillName",
            "/api/agents/:agentId/suspended-runs",
            "/api/agents/:agentId/threads/:threadId/objective",
            "/api/agents/:agentId/tools/:toolId",
            "/api/agents/:agentId/voice/listener",
            "/api/agents/:agentId/voice/speakers",
            "/api/agents/providers",
            "/api/auth/capabilities",
            "/api/auth/me",
            "/api/auth/permission-patterns",
            "/api/auth/roles/:roleId/permissions",
            "/api/auth/sso/callback",
            "/api/auth/sso/login",
            "/api/background-tasks",
            "/api/background-tasks/:backgroundTaskId",
            "/api/background-tasks/stream",
            "/api/channels/:platform/installations",
            "/api/channels/platforms",
            "/api/datasets",
            "/api/datasets/:datasetId",
            "/api/datasets/:datasetId/experiments",
            "/api/datasets/:datasetId/experiments/:experimentId",
            "/api/datasets/:datasetId/experiments/:experimentId/results",
            "/api/datasets/:datasetId/items",
            "/api/datasets/:datasetId/items/:itemId",
            "/api/datasets/:datasetId/items/:itemId/history",
            "/api/datasets/:datasetId/items/:itemId/versions/:datasetVersion",
            "/api/datasets/:datasetId/versions",
            "/api/editor/builder/infrastructure",
            "/api/editor/builder/models/available",
            "/api/editor/builder/registries",
            "/api/editor/builder/registries/:registryId/popular",
            "/api/editor/builder/registries/:registryId/preview",
            "/api/editor/builder/registries/:registryId/search",
            "/api/editor/builder/settings",
            "/api/editor/workflow-builder/settings",
            "/api/embedders",
            "/api/experiments",
            "/api/experiments/:experimentId",
            "/api/experiments/review-summary",
            "/api/logs",
            "/api/logs/:runId",
            "/api/logs/transports",
            "/api/mcp/:serverId/events",
            "/api/mcp/:serverId/resources",
            "/api/mcp/:serverId/tasks",
            "/api/mcp/:serverId/tools",
            "/api/mcp/:serverId/tools/:toolId",
            "/api/mcp/builtin",
            "/api/mcp/v0/servers",
            "/api/mcp/v0/servers/:id",
            "/api/memory/config",
            "/api/memory/observational-memory",
            "/api/memory/search",
            "/api/memory/status",
            "/api/memory/threads",
            "/api/memory/threads/:threadId",
            "/api/memory/threads/:threadId/messages",
            "/api/memory/threads/:threadId/working-memory",
            "/api/memory/working-memory",
            "/api/observability/branches",
            "/api/observability/capabilities",
            "/api/observability/discovery/entity-names",
            "/api/observability/discovery/entity-types",
            "/api/observability/discovery/environments",
            "/api/observability/discovery/metric-label-keys",
            "/api/observability/discovery/metric-label-values",
            "/api/observability/discovery/metric-names",
            "/api/observability/discovery/service-names",
            "/api/observability/discovery/tags",
            "/api/observability/feedback",
            "/api/observability/feedback/:feedbackId",
            "/api/observability/logs",
            "/api/observability/metrics",
            "/api/observability/scores",
            "/api/observability/scores/:scoreId",
            "/api/observability/traces",
            "/api/observability/traces/:traceId",
            "/api/observability/traces/:traceId/:spanId/scores",
            "/api/observability/traces/:traceId/branches/:spanId",
            "/api/observability/traces/:traceId/light",
            "/api/observability/traces/:traceId/spans/:spanId",
            "/api/observability/traces/:traceId/trajectory",
            "/api/observability/traces/light",
            "/api/openapi.json",
            "/api/processor-providers",
            "/api/processor-providers/:providerId",
            "/api/processors",
            "/api/processors/:processorId",
            "/api/schedules",
            "/api/schedules/:scheduleId",
            "/api/schedules/:scheduleId/triggers",
            "/api/scores/entity/:entityType/:entityId",
            "/api/scores/run/:runId",
            "/api/scores/scorer/:scorerId",
            "/api/scores/scorers",
            "/api/scores/scorers/:scorerId",
            "/api/stored/agents",
            "/api/stored/agents/:agentId/versions",
            "/api/stored/agents/:agentId/versions/:versionId",
            "/api/stored/agents/:agentId/versions/compare",
            "/api/stored/agents/:storedAgentId",
            "/api/stored/agents/:storedAgentId/dependents",
            "/api/stored/mcp-clients",
            "/api/stored/mcp-clients/:mcpClientId/versions",
            "/api/stored/mcp-clients/:mcpClientId/versions/:versionId",
            "/api/stored/mcp-clients/:mcpClientId/versions/compare",
            "/api/stored/mcp-clients/:storedMCPClientId",
            "/api/stored/prompt-blocks",
            "/api/stored/prompt-blocks/:promptBlockId/versions",
            "/api/stored/prompt-blocks/:promptBlockId/versions/:versionId",
            "/api/stored/prompt-blocks/:promptBlockId/versions/compare",
            "/api/stored/prompt-blocks/:storedPromptBlockId",
            "/api/stored/scorers",
            "/api/stored/scorers/:scorerId/versions",
            "/api/stored/scorers/:scorerId/versions/:versionId",
            "/api/stored/scorers/:scorerId/versions/compare",
            "/api/stored/scorers/:storedScorerId",
            "/api/stored/skills",
            "/api/stored/skills/:storedSkillId",
            "/api/stored/workflows",
            "/api/stored/workflows/:dynamicWorkflowId",
            "/api/stored/workspaces",
            "/api/stored/workspaces/:storedWorkspaceId",
            "/api/system/api-schema",
            "/api/system/packages",
            "/api/tool-providers",
            "/api/tool-providers/:providerId/auth-status/:authId",
            "/api/tool-providers/:providerId/connection-fields",
            "/api/tool-providers/:providerId/connections",
            "/api/tool-providers/:providerId/connections/:connectionId/usage",
            "/api/tool-providers/:providerId/health",
            "/api/tool-providers/:providerId/toolkits",
            "/api/tool-providers/:providerId/tools",
            "/api/tool-providers/:providerId/tools/:toolSlug/schema",
            "/api/tools",
            "/api/tools/:toolId",
            "/api/v1/conversations/:conversationId",
            "/api/v1/conversations/:conversationId/items",
            "/api/v1/responses/:responseId",
            "/api/vector/:vectorName/indexes",
            "/api/vector/:vectorName/indexes/:indexName",
            "/api/vectors",
            "/api/workflows",
            "/api/workflows/:workflowId",
            "/api/workflows/:workflowId/runs",
            "/api/workflows/:workflowId/runs/:runId",
            "/api/workflows/run-counts",
            "/api/workspaces",
            "/api/workspaces/:workspaceId",
            "/api/workspaces/:workspaceId/search",
            "/api/workspaces/:workspaceId/skills",
            "/api/workspaces/:workspaceId/skills-sh/popular",
            "/api/workspaces/:workspaceId/skills-sh/preview",
            "/api/workspaces/:workspaceId/skills-sh/search",
            "/api/workspaces/:workspaceId/skills/:skillName",
            "/api/workspaces/:workspaceId/skills/:skillName/references",
            "/api/workspaces/:workspaceId/skills/:skillName/references/:referencePath",
            "/api/workspaces/:workspaceId/skills/search",
            "/auth/github/callback",
            "/auth/github/connect",
            "/auth/me",
            "/browser/:agentId/stream",
            "/health",
            "/swagger-ui",
            "/web/artifacts/list",
            "/web/channel-accounts",
            "/web/codebase/resolve",
            "/web/config/custom-providers",
            "/web/config/default-model",
            "/web/config/features",
            "/web/config/models",
            "/web/config/om",
            "/web/config/providers",
            "/web/config/versions",
            "/web/factory/projects",
            "/web/factory/projects/:id",
            "/web/factory/projects/:id/attention",
            "/web/factory/projects/:id/audit",
            "/web/factory/projects/:id/boards",
            "/web/factory/projects/:id/boards/:boardKey",
            "/web/factory/projects/:id/boards/:boardKey/phases",
            "/web/factory/projects/:id/decisions",
            "/web/factory/projects/:id/environment",
            "/web/factory/projects/:id/environment/builds",
            "/web/factory/projects/:id/environment/builds/:buildId",
            "/web/factory/projects/:id/feed-events",
            "/web/factory/projects/:id/health/thresholds",
            "/web/factory/projects/:id/intake-order",
            "/web/factory/projects/:id/intake-routes",
            "/web/factory/projects/:id/intake-routes/:routeId",
            "/web/factory/projects/:id/intake-routes/reroute",
            "/web/factory/projects/:id/intake/not-routed",
            "/web/factory/projects/:id/intake/skipped",
            "/web/factory/projects/:id/metrics",
            "/web/factory/projects/:id/run-queue",
            "/web/factory/projects/:id/sandbox-envs",
            "/web/factory/projects/:id/session-activity",
            "/web/factory/projects/:id/session-rows",
            "/web/factory/projects/:id/sessions",
            "/web/factory/projects/:id/source-control-connections",
            "/web/factory/projects/:id/work-items",
            "/web/factory/projects/:id/work-items/:workItemId/session-repository",
            "/web/factory/projects/:id/work-items/activity",
            "/web/factory/projects/:id/work-items/filter-options",
            "/web/factory/projects/:id/work-items/starters",
            "/web/factory/skills",
            "/web/fs/list",
            "/web/github/pat",
            "/web/github/projects/:id/issues/:number",
            "/web/github/projects/:id/prs/:number",
            "/web/github/repos",
            "/web/github/status",
            "/web/github/subscriptions",
            "/web/intake/bindings",
            "/web/intake/config",
            "/web/intake/items",
            "/web/intake/label-routes",
            "/web/intake/sources",
            "/web/linear/status",
            "/web/source-control/projects/:id/sessions",
            "/web/source-control/projects/:id/settings",
            "/web/status",
            "/web/user-sessions/:sessionId",
            "/web/voice/settings",
            "/web/workspace/changes",
            "/web/workspace/changes/patches",
            "/web/workspace/file",
            "/web/workspace/files",
            "/web/workspace/rendered/list",
            "/web/workspace/tree"
          >>,
        PATCH |-> <<
            "/api/agents/:agentId/threads/:threadId/objective",
            "/api/datasets/:datasetId",
            "/api/datasets/:datasetId/experiments/:experimentId",
            "/api/datasets/:datasetId/experiments/:experimentId/results/:resultId",
            "/api/datasets/:datasetId/items/:itemId",
            "/api/memory/threads/:threadId",
            "/api/observability/feedback/:feedbackId/review-status",
            "/api/schedules/:scheduleId",
            "/api/stored/agents/:storedAgentId",
            "/api/stored/mcp-clients/:storedMCPClientId",
            "/api/stored/prompt-blocks/:storedPromptBlockId",
            "/api/stored/scorers/:storedScorerId",
            "/api/stored/skills/:storedSkillId",
            "/api/stored/workspaces/:storedWorkspaceId",
            "/api/tool-providers/:providerId/connections/:connectionId",
            "/web/factory/projects/:id",
            "/web/factory/projects/:id/boards/:boardKey",
            "/web/factory/projects/:id/environment",
            "/web/factory/projects/:id/intake-routes/:routeId",
            "/web/factory/projects/:id/repositories/:projectRepositoryId",
            "/web/factory/projects/:id/sandbox-envs/:name",
            "/web/factory/work-items/:id"
          >>,
        POST |-> <<
            "/api/a2a/:agentId",
            "/api/agent-builder/:actionId/create-run",
            "/api/agent-builder/:actionId/observe",
            "/api/agent-builder/:actionId/resume",
            "/api/agent-builder/:actionId/runs/:runId/cancel",
            "/api/agent-builder/:actionId/start",
            "/api/agent-builder/:actionId/stream",
            "/api/agent-controller/:controllerId/sessions",
            "/api/agent-controller/:controllerId/sessions/:sessionId/abort",
            "/api/agent-controller/:controllerId/sessions/:sessionId/follow-up",
            "/api/agent-controller/:controllerId/sessions/:sessionId/goal",
            "/api/agent-controller/:controllerId/sessions/:sessionId/messages",
            "/api/agent-controller/:controllerId/sessions/:sessionId/mode",
            "/api/agent-controller/:controllerId/sessions/:sessionId/model",
            "/api/agent-controller/:controllerId/sessions/:sessionId/notifications",
            "/api/agent-controller/:controllerId/sessions/:sessionId/resource",
            "/api/agent-controller/:controllerId/sessions/:sessionId/steer",
            "/api/agent-controller/:controllerId/sessions/:sessionId/thread",
            "/api/agent-controller/:controllerId/sessions/:sessionId/threads",
            "/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId/owner",
            "/api/agent-controller/:controllerId/sessions/:sessionId/threads/clone",
            "/api/agent-controller/:controllerId/sessions/:sessionId/tool-approval",
            "/api/agent-controller/:controllerId/sessions/:sessionId/tool-suspension",
            "/api/agents/:agentId/browser/close",
            "/api/agents/:agentId/browser/stream-ticket",
            "/api/agents/:agentId/clone",
            "/api/agents/:agentId/generate",
            "/api/agents/:agentId/instructions/enhance",
            "/api/agents/:agentId/model",
            "/api/agents/:agentId/model/reset",
            "/api/agents/:agentId/models/:modelConfigId",
            "/api/agents/:agentId/models/reorder",
            "/api/agents/:agentId/network",
            "/api/agents/:agentId/observe",
            "/api/agents/:agentId/recover",
            "/api/agents/:agentId/signals",
            "/api/agents/:agentId/stream",
            "/api/agents/:agentId/stream/ui",
            "/api/agents/:agentId/tools/:toolId/execute",
            "/api/agents/:agentId/voice/listen",
            "/api/agents/:agentId/voice/speak",
            "/api/auth/credentials/sign-in",
            "/api/auth/credentials/sign-up",
            "/api/auth/logout",
            "/api/auth/refresh",
            "/api/background-tasks/:backgroundTaskId/resume",
            "/api/channels/:platform/:agentId/disconnect",
            "/api/channels/:platform/:agentId/reconcile",
            "/api/channels/:platform/connect",
            "/api/datasets",
            "/api/datasets/:datasetId/compare",
            "/api/datasets/:datasetId/experiments",
            "/api/datasets/:datasetId/experiments/:experimentId/finalize",
            "/api/datasets/:datasetId/experiments/:experimentId/items/:itemId/run",
            "/api/datasets/:datasetId/experiments/:experimentId/results",
            "/api/datasets/:datasetId/generate-items",
            "/api/datasets/:datasetId/items",
            "/api/datasets/:datasetId/items/batch",
            "/api/datasets/cluster-failures",
            "/api/editor/builder/registries/:registryId/install",
            "/api/editor/workflow-builder/stream",
            "/api/mcp/:serverId/events/:eventName/emit",
            "/api/mcp/:serverId/events/:eventName/poll",
            "/api/mcp/:serverId/events/:eventName/stream",
            "/api/mcp/:serverId/messages",
            "/api/mcp/:serverId/resources/read",
            "/api/mcp/:serverId/tasks/:taskKey/cancel",
            "/api/mcp/:serverId/tasks/:taskKey/input",
            "/api/mcp/:serverId/tasks/find",
            "/api/mcp/:serverId/tools/:toolId/execute",
            "/api/memory/messages/delete",
            "/api/memory/observational-memory/buffer-status",
            "/api/memory/save-messages",
            "/api/memory/threads",
            "/api/memory/threads/:threadId/clone",
            "/api/memory/threads/:threadId/transfer",
            "/api/memory/threads/:threadId/working-memory",
            "/api/observability/feedback",
            "/api/observability/feedback/aggregate",
            "/api/observability/feedback/breakdown",
            "/api/observability/feedback/percentiles",
            "/api/observability/feedback/timeseries",
            "/api/observability/metrics/aggregate",
            "/api/observability/metrics/breakdown",
            "/api/observability/metrics/percentiles",
            "/api/observability/metrics/timeseries",
            "/api/observability/scores",
            "/api/observability/scores/aggregate",
            "/api/observability/scores/breakdown",
            "/api/observability/scores/percentiles",
            "/api/observability/scores/timeseries",
            "/api/observability/spans/aggregate",
            "/api/observability/spans/query",
            "/api/observability/threads/query",
            "/api/observability/traces/aggregate",
            "/api/observability/traces/delete",
            "/api/observability/traces/query",
            "/api/observability/traces/query/fields",
            "/api/observability/traces/query/values",
            "/api/observability/traces/score",
            "/api/processors/:processorId/execute",
            "/api/schedules",
            "/api/schedules/:scheduleId/pause",
            "/api/schedules/:scheduleId/resume",
            "/api/schedules/:scheduleId/run",
            "/api/scores",
            "/api/stored/agents",
            "/api/stored/agents/:agentId/versions",
            "/api/stored/agents/:agentId/versions/:versionId/activate",
            "/api/stored/agents/:agentId/versions/:versionId/restore",
            "/api/stored/agents/:storedAgentId/change-request",
            "/api/stored/agents/:storedAgentId/export",
            "/api/stored/agents/preview-instructions",
            "/api/stored/mcp-clients",
            "/api/stored/mcp-clients/:mcpClientId/versions",
            "/api/stored/mcp-clients/:mcpClientId/versions/:versionId/activate",
            "/api/stored/mcp-clients/:mcpClientId/versions/:versionId/restore",
            "/api/stored/prompt-blocks",
            "/api/stored/prompt-blocks/:promptBlockId/versions",
            "/api/stored/prompt-blocks/:promptBlockId/versions/:versionId/activate",
            "/api/stored/prompt-blocks/:promptBlockId/versions/:versionId/restore",
            "/api/stored/scorers",
            "/api/stored/scorers/:scorerId/versions",
            "/api/stored/scorers/:scorerId/versions/:versionId/activate",
            "/api/stored/scorers/:scorerId/versions/:versionId/restore",
            "/api/stored/skills",
            "/api/stored/skills/:storedSkillId/publish",
            "/api/stored/workflows",
            "/api/stored/workspaces",
            "/api/tool-providers/:providerId/authorize",
            "/api/tool-providers/:providerId/connection-status",
            "/api/tools/:toolId/execute",
            "/api/v1/conversations",
            "/api/v1/responses",
            "/api/vector/:vectorName/create-index",
            "/api/vector/:vectorName/query",
            "/api/vector/:vectorName/upsert",
            "/api/workflows/:workflowId/create-run",
            "/api/workflows/:workflowId/observe",
            "/api/workflows/:workflowId/restart",
            "/api/workflows/:workflowId/resume",
            "/api/workflows/:workflowId/runs/:runId/cancel",
            "/api/workflows/:workflowId/runs/:runId/steps/execute",
            "/api/workflows/:workflowId/start",
            "/api/workflows/:workflowId/stream",
            "/api/workflows/:workflowId/time-travel",
            "/api/workflows/events",
            "/api/workspaces/:workspaceId/skills-sh/install",
            "/api/workspaces/:workspaceId/skills-sh/remove",
            "/api/workspaces/:workspaceId/skills-sh/update",
            "/web/agent-controller/:controllerId/skills/invoke",
            "/web/agent-controller/:controllerId/skills/prepare",
            "/web/config/custom-providers",
            "/web/config/custom-providers/check",
            "/web/config/providers/:provider/oauth/complete",
            "/web/config/providers/:provider/oauth/poll",
            "/web/config/providers/:provider/oauth/start",
            "/web/factory/projects",
            "/web/factory/projects/:id/attention/:kind/:sourceId/:occurrence/archive",
            "/web/factory/projects/:id/attention/:kind/:sourceId/:occurrence/read",
            "/web/factory/projects/:id/attention/:kind/:sourceId/:occurrence/restore",
            "/web/factory/projects/:id/attention/read-all",
            "/web/factory/projects/:id/boards",
            "/web/factory/projects/:id/boards/:boardKey/reset",
            "/web/factory/projects/:id/decisions/:decisionId/approve",
            "/web/factory/projects/:id/decisions/:decisionId/dismiss",
            "/web/factory/projects/:id/decisions/:decisionId/retry",
            "/web/factory/projects/:id/environment/build",
            "/web/factory/projects/:id/intake-routes",
            "/web/factory/projects/:id/intake-routes/reorder",
            "/web/factory/projects/:id/intake-routes/reroute",
            "/web/factory/projects/:id/intake/dry-run",
            "/web/factory/projects/:id/intake/not-routed/:decisionId/route-again",
            "/web/factory/projects/:id/intake/test",
            "/web/factory/projects/:id/runs/start",
            "/web/factory/projects/:id/skills",
            "/web/factory/projects/:id/source-control-connections",
            "/web/factory/projects/:id/source-control-connections/:connectionId/repositories",
            "/web/factory/projects/:id/work-items",
            "/web/factory/projects/:id/work-items/:workItemId/automation-runs",
            "/web/factory/projects/:id/work-items/:workItemId/transition",
            "/web/github/pat",
            "/web/github/projects/:id/commit",
            "/web/github/projects/:id/pr",
            "/web/github/projects/:id/push",
            "/web/github/webhook",
            "/web/source-control/projects/:id/sessions",
            "/web/source-control/projects/:id/settings",
            "/web/telemetry/activity",
            "/web/user-sessions/:sessionId/owner",
            "/web/user-sessions/:sessionId/parked-approval",
            "/web/user-sessions/:sessionId/sandbox/recreate",
            "/web/user-sessions/:sessionId/sandbox/start",
            "/web/voice/live-session",
            "/web/voice/transcribe"
          >>,
        PUT |-> <<
            "/api/agent-controller/:controllerId/sessions/:sessionId/goal",
            "/api/agent-controller/:controllerId/sessions/:sessionId/permissions/category",
            "/api/agent-controller/:controllerId/sessions/:sessionId/permissions/tool",
            "/api/agent-controller/:controllerId/sessions/:sessionId/state",
            "/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId",
            "/api/agents/:agentId/threads/:threadId/objective",
            "/api/observability/feedback/:feedbackId",
            "/api/stored/agents/:storedAgentId/favorite",
            "/api/stored/skills/:storedSkillId/favorite",
            "/web/config/default-model",
            "/web/config/model-packs",
            "/web/config/om/:role/model",
            "/web/config/om/observe-attachments",
            "/web/config/om/thresholds",
            "/web/config/providers/:provider/key",
            "/web/config/session-model",
            "/web/factory/projects/:id/intake-order",
            "/web/factory/projects/:id/sandbox-envs/:name",
            "/web/factory/projects/:id/skills/:name",
            "/web/factory/projects/:id/work-items/:workItemId/working-pull-request",
            "/web/intake/bindings",
            "/web/intake/config",
            "/web/intake/label-routes",
            "/web/user-sessions/:sessionId/title",
            "/web/user-sessions/:sessionId/visibility",
            "/web/voice/settings"
          >>
      ],
      gitlab |-> [
        GET |-> <<
            "/web/gitlab/issues/:issueId",
            "/web/gitlab/projects",
            "/web/gitlab/projects/:id/prs/:number",
            "/web/gitlab/status",
            "/web/gitlab/subscriptions"
          >>,
        POST |-> <<
            "/web/gitlab/projects/registration",
            "/web/gitlab/webhook"
          >>
      ]],
    reference |-> [file |-> "Scarlett-HTTP.openapi.yaml",
      declarations |-> 559,
      operations |-> 562,
      imported |-> 382,
      handler_derived_rows |-> 177,
      wildcard_rows |-> 3,
      contract_file |-> "Endpoint-contract.yaml",
      contract_operations |-> 563,
      retired_operations |-> 1,
      live_checked |-> FALSE]]
DocProvenance ==
  [title |-> "Source map and evidence ledger",
    notes |-> <<"Appendix B / Provenance",
      "The specification stands alone offline. Source links point to the implementation baseline 42db5275 and require repository access. For a new release, record a new commit, rerun the checks and preserve the earlier evidence under its original identity.">>,
    read_the_implementation_in_this_order |-> [files |-> <<[path |-> "README.md",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/README.md"],
        [path |-> "crates/scarlett-server/src/main.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-server/src/main.rs"],
        [path |-> "crates/scarlett-core/src/lib.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-core/src/lib.rs"],
        [path |-> "crates/scarlett-core/src/contracts/factory_dispatch_cycle.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-core/src/contracts/factory_dispatch_cycle.rs"],
        [path |-> "crates/scarlett-runtime/src/dispatcher/serve.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/dispatcher/serve.rs"],
        [path |-> "crates/scarlett-runtime/src/pg/factory_dispatch_leases.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/pg/factory_dispatch_leases.rs"],
        [path |-> "crates/scarlett-runtime/src/providers/mod.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/providers/mod.rs"],
        [path |-> "crates/scarlett-runtime/src/turn/round_driver.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/turn/round_driver.rs"],
        [path |-> "crates/scarlett-runtime/src/turn/controller_turn.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/turn/controller_turn.rs"],
        [path |-> "crates/scarlett-runtime/src/turn/turn_loop.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/turn/turn_loop.rs"],
        [path |-> "crates/scarlett-runtime/src/turn/sandbox_tool_runner.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/turn/sandbox_tool_runner.rs"],
        [path |-> "crates/scarlett-runtime/src/sandbox/supervisor.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/sandbox/supervisor.rs"],
        [path |-> "crates/scarlett-runtime/src/sandbox/compiler_image.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/sandbox/compiler_image.rs"],
        [path |-> "crates/scarlett-runtime/src/artifacts.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/artifacts.rs"],
        [path |-> "crates/scarlett-runtime/src/run_start/checkout.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/run_start/checkout.rs"],
        [path |-> "crates/scarlett-runtime/src/run_start/checkout/publication.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/run_start/checkout/publication.rs"],
        [path |-> "crates/scarlett-runtime/src/bin/scarlett-verify.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-runtime/src/bin/scarlett-verify.rs"],
        [path |-> "crates/scarlett-server/src/api/factory-router.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-server/src/api/factory-router.rs"],
        [path |-> "crates/scarlett-server/src/api/factory-request-gate.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-server/src/api/factory-request-gate.rs"],
        [path |-> "crates/scarlett-server/src/api/factory-legacy-api-gate.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-server/src/api/factory-legacy-api-gate.rs"],
        [path |-> "crates/scarlett-server/src/api/factory-route-registry.generated.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-server/src/api/factory-route-registry.generated.rs"],
        [path |-> "crates/scarlett-server/src/api/factory-automation-runs.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-server/src/api/factory-automation-runs.rs"],
        [path |-> "crates/scarlett-server/src/api/factory-controller-turn.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-server/src/api/factory-controller-turn.rs"],
        [path |-> "crates/scarlett-server/src/api/factory-github-project-git.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-server/src/api/factory-github-project-git.rs"],
        [path |-> "crates/scarlett-server/src/api/factory-verification.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-server/src/api/factory-verification.rs"],
        [path |-> "crates/scarlett-server/examples/acceptance.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/crates/scarlett-server/examples/acceptance.rs"],
        [path |-> "rust/verified-factory/crates/engine/src/domain.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/rust/verified-factory/crates/engine/src/domain.rs"],
        [path |-> "rust/verified-factory/crates/shell/src/lib.rs",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/rust/verified-factory/crates/shell/src/lib.rs"],
        [path |-> "rust/verified-factory/specs/control_plane.qnt",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/rust/verified-factory/specs/control_plane.qnt"],
        [path |-> "rust/verified-factory/specs/lease_pool.qnt",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/rust/verified-factory/specs/lease_pool.qnt"],
        [path |-> "verification/tla/Scheduler.tla",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/verification/tla/Scheduler.tla"],
        [path |-> "scripts/verified-one.sh",
          url |-> "historical-revision://42db5275b5b7662dad856f82d5b56b9e70ce7832/scripts/verified-one.sh"]>>],
    all_cargo_manifest_locations |-> [notes |-> <<"41 manifests at 42db5275: the workspace root, its four members, a web proof crate, tools and the excluded rust/ and verification/ packages. This count is different from the number of independently deployed services.">>,
      paths |-> <<"Cargo.toml",
        "crates/scarlett-core/Cargo.toml",
        "crates/scarlett-runtime/Cargo.toml",
        "crates/scarlett-server/Cargo.toml",
        "crates/scarlett-web/Cargo.toml",
        "crates/scarlett-web/proofs/flow-count/Cargo.toml",
        "rust/browser-parity/Cargo.toml",
        "rust/deploy-native-rs/Cargo.toml",
        "rust/factory-ops-cli/Cargo.toml",
        "rust/loopback-model-rs/Cargo.toml",
        "rust/outcome/Cargo.toml",
        "rust/outcome/types/Cargo.toml",
        "rust/parity-harness-rs/Cargo.toml",
        "rust/parity/fake-provider/Cargo.toml",
        "rust/replay-db-rs/Cargo.toml",
        "rust/replay-runner-rs/Cargo.toml",
        "rust/review-approval-rs/Cargo.toml",
        "rust/sandbox-env-rs/Cargo.toml",
        "rust/skill-eval-viewer-rs/Cargo.toml",
        "rust/skill-tools-rs/Cargo.toml",
        "rust/static-ui-smoke/Cargo.toml",
        "rust/tools/collation-datagen/Cargo.toml",
        "rust/tools/gate-runner/Cargo.toml",
        "rust/tools/lab-runner/Cargo.toml",
        "rust/tools/native-smoke/Cargo.toml",
        "rust/tools/oracle-runner/Cargo.toml",
        "rust/tools/parity-ops/Cargo.toml",
        "rust/tools/parity-runner/Cargo.toml",
        "rust/tools/parity-support/Cargo.toml",
        "rust/tools/replay-suite/Cargo.toml",
        "rust/tools/sql-fixture-loader/Cargo.toml",
        "rust/velvet-feeder-rs/Cargo.toml",
        "rust/velvet-merge-rs/Cargo.toml",
        "rust/verified-factory/Cargo.toml",
        "rust/verified-factory/crates/conformance/Cargo.toml",
        "rust/verified-factory/crates/engine/Cargo.toml",
        "rust/verified-factory/crates/factory-cli/Cargo.toml",
        "rust/verified-factory/crates/shell/Cargo.toml",
        "rust/verified-factory/verify/flux-check/Cargo.toml",
        "rust/verified-factory/verify/verus-check/Cargo.toml",
        "verification/kani/Cargo.toml">>],
    evidence_by_revision |-> [revisions |-> <<[source |-> "Architecture v2, Systems Atlas and build specification",
          evidence |-> "Design principles, three loops, target deployment, resource policy, evidence chain and trial goals. Earlier source descriptions are superseded where the pinned revision changed behavior."],
        [source |-> "Earlier source review and audit lab",
          evidence |-> "Control command measurements, lookup experiments, sandbox image comparison and bounded formal checks. These remain laboratory evidence."],
        [source |-> "[2fb6542d](historical-revision://2fb6542d)",
          evidence |-> "Verified-loop patch and earlier portable acceptance kit. The recorded fixture tree, 111 selected Rust cases and 51 HTTP checks belong to this milestone."],
        [source |-> "[1e60c7b8](historical-revision://1e60c7b8)",
          evidence |-> "Merged verified-loop patch. The preceding integration was tested before one further upstream change. A byte-for-byte comparison verified the applied patch."],
        [source |-> "[f84e2533](historical-revision://f84e2533)",
          evidence |-> "Baseline of the v3 contract and its TLC records. Superseded as the implementation reference by 42db5275."],
        [source |-> "v3 bundle (Scarlett-v3)",
          evidence |-> "Five passing finite checks, 36 fault controls and catalog validation, reproduced exactly with the same TLC build for v4."],
        [source |-> "[42db5275](historical-revision://42db5275)",
          evidence |-> "Implementation baseline for v4: inventory, path relocation, endpoint classification of all 563 cleaned contract operations, HTTP contract model and implementation status. Read-only review. A production acceptance record is still required."]>>,
      notes |-> <<"Method references from the earlier Rust reviews included the async Rust reviewer guidance on cancellation, supervision and bounded concurrency, and the Holzman Rust playbooks for latency, runtime architecture, zero-cost abstractions, SIMD, mechanical sympathy and engineering standards.">>]]
Cases == DOMAIN Acceptance
Routes == DocEndpoints.complete_declaration_index
Rows(r) == UNION {{<<m,r[m][i]>> : i \in DOMAIN r[m]} : m \in DOMAIN r}
AllRoutes == Rows(Routes.wrapper) \cup Rows(Routes.base) \cup Rows(Routes.gitlab)
IDs == {r.id : r \in {RequirementIndex[i] : i \in DOMAIN RequirementIndex}}
Values(s) == {s[i] : i \in DOMAIN s}
CaseOracle == [A01 |-> [stimulus |-> "Retry one request, vary expectedRevision or surrounding whitespace, then change card, role, skill or arguments.",
      expected |-> "One durable decision. Replay equivalent input after preflight. Reject conflicting input and stale first submissions.",
      reasons |-> <<"accepted">>],
    A02 |-> [stimulus |-> "Model endpoint lists models but refuses inference.",
      expected |-> "Live case fails visibly. No scripted substitution or tool execution.",
      reasons |-> <<"no-live">>],
    A03 |-> [stimulus |-> "Turn reaches the round cap with approvals on and off.",
      expected |-> "Exhaustion is distinct from completion. Resume preserves the target durable budget.",
      reasons |-> <<"exhausted">>],
    A04 |-> [stimulus |-> "Duplicate, late or mismatched approval arrives.",
      expected |-> "One effect at most for the exact current call and arguments.",
      reasons |-> <<"accepted">>],
    A05 |-> [stimulus |-> "Historical context exceeds the projection limit.",
      expected |-> "The model receives complete exchanges and bounded recent context. Full replay remains intact.",
      reasons |-> <<"accepted">>],
    A06 |-> [stimulus |-> "Cancellation occurs while queued, running or draining.",
      expected |-> "No new child after cancellation. Cleanup and slot recovery are observable.",
      reasons |-> <<"cancelled">>],
    A07 |-> [stimulus |-> "Required reviewer is unavailable, slow, malformed or the author.",
      expected |-> "Evidence incomplete. No independent model approval claimed.",
      reasons |-> <<"review-incomplete">>],
    A08 |-> [stimulus |-> "A test command is filtered, selects zero cases, ignores a mandatory case or merely checks compilation.",
      expected |-> "Publication blocked. Record why the manifest was unsatisfied.",
      reasons |-> <<"filter",
        "empty",
        "ignore",
        "check">>],
    A09 |-> [stimulus |-> "A receipt is stale, wrong-tree, wrong-policy or issued by the wrong authority.",
      expected |-> "No publication and a typed reason.",
      reasons |-> <<"tree",
        "issuer",
        "policy",
        "expired",
        "generation">>],
    A10 |-> [stimulus |-> "The last permitted repair fails.",
      expected |-> "No further unverified edit. Reported tree matches the last checked tree.",
      reasons |-> <<"failed-repair">>],
    A11 |-> [stimulus |-> "Two workers compute the same authorized action and one loses its lease.",
      expected |-> "One accepted result. Stale generation rejected even if content matches.",
      reasons |-> <<"accepted">>],
    A12 |-> [stimulus |-> "An image or index changes while pinned.",
      expected |-> "No mutable replacement exposed to readers. Quarantine the object and invalidate dependent work.",
      reasons |-> <<"changed-image">>],
    A13 |-> [stimulus |-> "A host dies between durable claim and worker acknowledgment.",
      expected |-> "A new epoch reconciles the claim. Committed work is never silently lost.",
      reasons |-> <<"accepted">>],
    A14 |-> [stimulus |-> "A notification is dropped under sustained load.",
      expected |-> "Poll recovery discovers durable work. Lease renewal and completion remain live.",
      reasons |-> <<"accepted">>],
    A15 |-> [stimulus |-> "Two or more verified candidates race on the same target.",
      expected |-> "One wins each expected-head update. Every loser is re-based and reverified, or ends with generation-exhausted or budget-exhausted when its funded retries run out.",
      reasons |-> <<"accepted",
        "generation-exhausted",
        "budget-exhausted">>],
    A16 |-> [stimulus |-> "The PR provider succeeds and the local audit write fails.",
      expected |-> "Reconciliation repairs the audit and subscription without a duplicate PR.",
      reasons |-> <<"accepted">>],
    A17 |-> [stimulus |-> "A missing Git comparison ref or failed diff is encountered.",
      expected |-> "Explicit error. Never return a misleading clean branch.",
      reasons |-> <<"diff-error">>],
    A18 |-> [stimulus |-> "Tenant or credential scope changes before execution.",
      expected |-> "Reject or reauthorize before effects. No cross-scope cache or client reuse.",
      reasons |-> <<"scope-changed">>],
    A19 |-> [stimulus |-> "The evaluator detects a protected-policy edit.",
      expected |-> "Separate trust-boundary review. The candidate cannot approve weakened tests.",
      reasons |-> <<"separate-policy-review">>],
    A20 |-> [stimulus |-> "The live trial regresses on correctness or cost.",
      expected |-> "Stop new grants, reconcile ongoing effects, roll back and retain evidence.",
      reasons |-> <<"rolled-back">>]]
Ranks == <<0, 0, 0, 1, 2, 0, 1, 1, 3, 4, 3>>
CatalogOK ==
    /\ Acceptance = CaseOracle
    /\ \A i,k \in DOMAIN RequirementIndex :
        RequirementIndex[k].id \in Values(RequirementIndex[i].depends_on) => Ranks[k] < Ranks[i]
    /\ Cardinality(Rows(Routes.wrapper)) = 4
    /\ Cardinality(Rows(Routes.base)) = 548
    /\ Cardinality(Rows(Routes.gitlab)) = 7
    /\ Cardinality(AllRoutes) = 559
    /\ Cardinality(Values(DocProvenance.all_cargo_manifest_locations.paths)) = 41
    /\ Cardinality(Cases) = 20 /\ Cardinality(DOMAIN Roadmap) = 9
    /\ Cardinality(IDs) = Len(RequirementIndex)
    /\ UNION {Values(RequirementIndex[i].acceptance) :
               i \in DOMAIN RequirementIndex} = Cases
    /\ \A i \in DOMAIN RequirementIndex :
          /\ RequirementIndex[i].stage \in DOMAIN Roadmap
          /\ Values(RequirementIndex[i].depends_on) \subseteq IDs
    /\ Len(DocRunbook.use_the_kit_entry_points.operations) = 8
    /\ Cardinality({p[2] : p \in (Rows(Routes.base) \cup Rows(Routes.gitlab))}) = 456
    /\ Len(DocExecution.steps) = 12
    /\ Targets[1].value = 100 /\ Targets[2].value = 10 /\ Targets[3].value = 30

\* -------------- One funded request through independent release -------
\* Test drivers select inputs. Guards and recorded outcomes are separate.
\* Most drivers use one job. A15 forces competing intents. Parallel admits
\* arbitrary interleavings, including a head move before the second seal.
ASSUME CatalogOK
VARIABLES scenario, variant, jobs, commits, fleet, rollout
v == <<scenario,variant,jobs,commits,fleet,rollout>>
Drivers == Cases \cup {"Clean","Parallel","LostBill","Script","Wire","StaleDecision","LostReply","Denied","Authority","Feature","StaleFirst","CapRace"}
Choices(s) == CASE s = "A01" -> {"same","revision","space","concurrent"}
                [] s \in {"Denied","CapRace"} -> {"seal","delivery"}
                [] s = "Authority" -> {"content","revoked","expired","owner"}
                [] s = "Feature" -> {"absent","occupied","default","lost"}
                [] s = "A03" -> {"manual","automatic"}
                [] s = "A04" -> {"wrong-args","late"}
                [] s = "A06" -> {"queued","running","draining","seal","intent"}
                [] s = "LostReply" -> {"found","absent","mismatch"}
                [] s = "A07" -> {"missing","slow","invalid","self"}
                [] s = "A08" -> {"filter","empty","ignore","check"}
                [] s = "A09" -> {"tree","issuer","policy","expired","generation"}
                [] s = "A20" -> {"cost","quality"}
                [] s = "Parallel" -> {"normal","deep"}
                [] s = "Wire" -> {"unknownVersion","reserved","noncanonical","overlong"}
                [] OTHER -> {"normal"}
Workers(s) == IF s \in {"A15","Parallel","Denied","CapRace"} THEN 1..2 ELSE {1}
Budget == CASE scenario = "Denied" -> 2 [] variant = "deep" -> 6 [] OTHER -> 4
GenCap == CASE scenario = "CapRace" -> 1 [] variant = "deep" -> 3 [] OTHER -> 2

Reserve == 2
CanRetry(w) == w.gen < GenCap /\ w.spent + Reserve <= Budget
RoundLimit == 2
Window == 2
Archive == <<<<"first","one">>,<<"second","two">>,<<"third","three">> >>
Required == {"build","unit","protected"}
Manifest == [repo |-> "scarlett",target |-> "main",policy |-> "trusted",
             tools |-> "locked", checks |-> Required]
Request(j) == [org |-> "local",project |-> "p",requestId |-> j,card |-> "c",
             role |-> "work",skillName |-> "fix",arguments |-> "x",expectedRevision |-> 7]
Key(r) == <<r.org,r.project,r.requestId>>
Trim(a) == IF a = " x " THEN "x" ELSE a
EffectInput(r) == <<r.card,r.role,r.skillName,Trim(r.arguments)>>
Intake(j,prior,r) ==
    IF prior = 0 THEN IF r.expectedRevision = 7 THEN "new" ELSE "stale"
    ELSE IF Key(r) = Key(Request(j)) /\ EffectInput(r) = EffectInput(Request(j))
         /\ (Fault # "revision" \/ r.expectedRevision = Request(j).expectedRevision)
    THEN "replay" ELSE "conflict"
RetryInput(j) == CASE variant = "revision" -> [Request(j) EXCEPT !.expectedRevision = 8]
                [] variant = "space" -> [Request(j) EXCEPT !.arguments = " x "]
                [] OTHER -> Request(j)
Empty == [pc |-> "request", body |-> 0, admittedBy |-> 0, decisions |-> 0, retired |-> <<>>, ledger |-> <<>>, replayed |-> FALSE, conflict |-> FALSE,
          gen |-> 0, parent |-> 0, epoch |-> 1, ack |-> FALSE, missed |-> FALSE,
          held |-> 0, ticket |-> <<>>, spent |-> 0, calls |-> 0, unknown |-> FALSE,
          decision |-> <<>>, method |-> "unset", launches |-> 0,
          live |-> FALSE, projected |-> <<>>, paused |-> FALSE,
          round |-> 0, approval |-> <<>>, effects |-> {}, rejected |-> FALSE,
          slot |-> FALSE, cancelled |-> FALSE, pinned |-> FALSE,
          quarantined |-> FALSE, winner |-> 0, staleRejected |-> FALSE, scope |-> "current", late |-> FALSE,
          checked |-> <<>>, proof |-> <<>>, reviewed |-> FALSE, sealed |-> FALSE,
          audit |-> FALSE, subscription |-> FALSE, lost |-> FALSE, auditFailed |-> FALSE,
          renewed |-> FALSE, reviewStatus |-> "pending", observed |-> FALSE, frozen |-> FALSE, reason |-> "pending"]
Init ==
    /\ fleet = 0 /\ rollout = 0
    /\ scenario \in Drivers /\ variant \in Choices(scenario)
    /\ jobs = [j \in Workers(scenario) |-> Empty] /\ commits = <<>>
At(j,p) == jobs[j].pc = p
Index == Len(commits)
Found(j) == \E k \in 1..Index : commits[k].job = j
RunKey(j,w) == <<Key(Request(j)),j,w.epoch,w.gen,w.parent>>
\* The grant fixes the attempt before dispatch. A later repair reserves a
\* different call under that same attempt. The ledger copies the original
\* ticket and adds the reconciled unit charge. No live API is called.
Ticket(j,w,n) == [attempt |-> RunKey(j,w), call |-> n, reserved |-> Reserve,
                  provider |-> IF scenario \in {"Script","A02"} THEN "nonlive" ELSE "rig-live",
                  model |-> "pinned-model", scope |-> "current"]
Charge(t) == [ticket |-> t, billed |-> 1, owner |-> "ledger"]
Fund(j,w) == [w EXCEPT !.held = Reserve, !.ticket = Ticket(j,w,w.round+1)]
Digest(j,w) == << "content",j,w.parent,w.gen,w.round >>
Tree(j,w) == <<j,w.epoch,w.gen,w.parent,w.round,Digest(j,w)>>
Call(j,w) == <<Tree(j,w),"patch","args-v1",w.scope,Manifest.policy>>
EffectKind == CASE scenario = "Feature" -> "create-branch"
                [] scenario = "A16" -> "create-pr"
                [] OTHER -> "integrate"
Destination == CASE scenario = "Feature" /\ variant # "default" -> "topic"
                 [] scenario = "A16" -> "pr:topic"
                 [] OTHER -> Manifest.target
Before(w) == IF EffectKind = "integrate" THEN w.parent ELSE "absent"
EffectKey(j,w) == <<RunKey(j,w),EffectKind,Destination,Before(w),Digest(j,w)>>
Receipt(j,w) == [tree |-> Tree(j,w), effect |-> EffectKey(j,w), scope |-> w.scope,
                 contract |-> Manifest, issuer |-> "verifier",
                 valid |-> TRUE, filtered |-> FALSE, ignored |-> {}, executed |-> Required, failures |-> 0]
Presented(j,w) ==
    LET p == Receipt(j,w) IN
    CASE scenario = "A08" ->
            CASE variant = "empty" -> [p EXCEPT !.executed = {}]
              [] variant = "check" -> [p EXCEPT !.executed = {"build"}]
              [] variant = "filter" -> [p EXCEPT !.filtered = TRUE]
              [] OTHER -> [p EXCEPT !.ignored = {"unit"}, !.executed = {"build","protected"}]
      [] scenario = "A09" ->
            CASE variant = "tree" -> [p EXCEPT !.tree = <<0>>]
              [] variant = "issuer" -> [p EXCEPT !.issuer = "builder"]
              [] variant = "policy" -> [p EXCEPT !.contract.policy = "old"]
              [] variant = "expired" -> [p EXCEPT !.valid = FALSE]
              [] OTHER -> [p EXCEPT !.tree[3] = w.gen - 1]
      [] scenario = "A10" -> [p EXCEPT !.failures = 1]
      [] OTHER -> p
EvidenceError(j,w,p) ==
    IF ~p.valid THEN "expired"
    ELSE IF p.issuer # "verifier" THEN "issuer"
    ELSE IF p.contract # Manifest \/ p.effect # EffectKey(j,w) \/ p.scope # w.scope THEN "policy"
    ELSE IF Len(p.tree) # Len(Tree(j,w)) THEN "tree"
    ELSE IF p.tree[3] # w.gen THEN "generation"
    ELSE IF p.tree # Tree(j,w) THEN "tree"
    ELSE IF p.filtered THEN "filter"
    ELSE IF p.ignored # {} THEN "ignore"
    ELSE IF p.executed = {} THEN "empty"
    ELSE IF p.executed # Required THEN "check"
    ELSE IF p.failures # 0 THEN "failed-repair" ELSE "ok"
ReleaseDecision(j,w) ==
    [owner |-> CASE EffectKind = "create-pr" -> "operator"
                    [] EffectKind = "create-branch" -> "checkout-worker"
                    [] OTHER -> "release-service", epoch |-> w.epoch, tree |-> Tree(j,w),
     scope |-> w.scope, dest |-> <<Manifest.repo,Destination>>, effect |-> EffectKey(j,w),
     expected |-> Before(w), kind |-> EffectKind,
     contract |-> Manifest, parent |-> w.parent]
\* Future negotiated envelope only. The legacy VF stream has no version field.
Frame == [version |-> IF variant = "unknownVersion" THEN 99 ELSE 1,
          reserved |-> IF variant = "reserved" THEN 1 ELSE 0,
          canonical |-> variant # "noncanonical",
          bytes |-> IF variant = "overlong" THEN 25 ELSE 24]
WireOK(f) == f.version = 1 /\ f.reserved = 0 /\ f.canonical /\ f.bytes = 24
Matched(j) == \E k \in 1..Index :
    /\ commits[k].job = j /\ commits[k].effect = jobs[j].decision.effect
    /\ commits[k].observed.digest = Digest(j,jobs[j])
Write(j,w) == /\ jobs' = [jobs EXCEPT ![j] = w] /\ UNCHANGED commits
Move(j,p) == Write(j,[jobs[j] EXCEPT !.pc = p])
Finish(j,w,r) ==
    Write(j,[w EXCEPT !.pc = "terminal", !.reason = r, !.slot = FALSE,
                      !.pinned = FALSE, !.held = 0, !.ticket = <<>>])
Accept(j) ==
    /\ At(j,"request")
    /\ IF ~WireOK(Frame) THEN Finish(j,jobs[j],"bad-frame")
       ELSE IF Intake(j,0,IF scenario = "StaleFirst" THEN [Request(j) EXCEPT !.expectedRevision = 6] ELSE Request(j)) = "stale"
       THEN Finish(j,jobs[j],"stale-revision")
       ELSE \E client \in (IF variant = "concurrent" THEN {1,2} ELSE {1}) :
           Write(j,[jobs[j] EXCEPT !.body = 1, !.decisions = 1, !.admittedBy = client,
                     !.pc = IF scenario = "A01" THEN "repeat" ELSE "authorize"])
\* Concurrent clients both preflight an empty row. Either may linearize
\* first. The loser re-reads the durable count at the conditional insert.
Repeat(j) ==
    /\ At(j,"repeat") /\ jobs[j].body = 1
    /\ LET w == jobs[j]
           prior == IF variant = "concurrent" /\ Fault = "twice" THEN 0 ELSE w.decisions
           reply == Intake(j,prior,RetryInput(j)) IN
       Write(j,[w EXCEPT !.replayed = (reply = "replay"),
         !.decisions = IF reply = "new" THEN @+1 ELSE @, !.pc = "conflict"])
Conflict(j) ==
    /\ At(j,"conflict") /\ jobs[j].body # 2
    /\ Write(j,[jobs[j] EXCEPT !.conflict =
        (\A r \in {[Request(j) EXCEPT !.arguments = "y"],[Request(j) EXCEPT !.role = "review"],
                     [Request(j) EXCEPT !.card = "other"],[Request(j) EXCEPT !.skillName = "lint"]} :
              Intake(j,1,r) = "conflict"), !.pc = "authorize"])
Authorize(j) ==
    /\ At(j,"authorize") /\ jobs[j].body = 1
    /\ Write(j,[jobs[j] EXCEPT !.pc = IF scenario = "A14" THEN "poll" ELSE "queue",
                                      !.missed = (scenario = "A14")])
Poll(j) == At(j,"poll") /\ Move(j,"queue")
CancelHere(p) == scenario = "A06" /\ variant = p
RetryOrFinish(j,site) ==
    LET w == jobs[j]
        x == [Empty EXCEPT !.body = w.body, !.admittedBy = w.admittedBy, !.decisions = w.decisions, !.gen = w.gen,
            !.epoch = w.epoch, !.spent = w.spent, !.calls = w.calls, !.ledger = w.ledger,
            !.effects = w.effects, !.launches = w.launches,
            !.replayed = w.replayed, !.conflict = w.conflict, !.missed = w.missed,
            !.late = w.late, !.staleRejected = w.staleRejected, !.renewed = w.renewed, !.auditFailed = w.auditFailed,
            !.retired = Append(w.retired,<<site,EffectKey(j,w),w.proof,w.decision>>)]
    IN IF CanRetry(w) \/ Fault = "requeue" THEN Write(j,[x EXCEPT !.pc = "queue"])
       ELSE Finish(j,x,IF w.gen >= GenCap THEN "generation-exhausted" ELSE "budget-exhausted")
Grant(j) ==
    /\ At(j,"queue") /\ ~CancelHere("queued")
    /\ LET w == jobs[j] IN
        /\ CanRetry(w) /\ w.held = 0
        /\ Write(j,Fund(j,[Empty EXCEPT !.pc = "claim", !.body = w.body, !.admittedBy = w.admittedBy, !.decisions = w.decisions,
              !.retired = w.retired, !.ledger = w.ledger,
              !.gen = w.gen + 1, !.epoch = w.epoch, !.parent = Index,
              !.spent = w.spent, !.calls = w.calls,
              !.effects = w.effects, !.launches = w.launches, !.replayed = w.replayed,
              !.conflict = w.conflict, !.missed = w.missed]))
Claim(j) ==
    /\ At(j,"claim")
    /\ LET w == jobs[j] IN
       IF scenario = "A13" /\ w.epoch = 1
       THEN LET x == [w EXCEPT !.epoch = 2, !.ticket = <<>>, !.held = 0,
                               !.retired = Append(w.retired,<<"claim",EffectKey(j,w),w.proof,w.decision>>)] IN
            IF CanRetry(x) THEN Write(j,[x EXCEPT !.pc = "queue"])
            ELSE Finish(j,x,IF x.gen >= GenCap THEN "generation-exhausted" ELSE "budget-exhausted")
       ELSE Write(j,[w EXCEPT !.ack = TRUE, !.pinned = TRUE, !.pc = "pin"])
Pin(j) ==
    /\ At(j,"pin")
    /\ LET w == jobs[j] IN
       IF scenario = "A12"
       THEN Finish(j,[w EXCEPT !.quarantined = TRUE],"changed-image")
       ELSE IF scenario = "A11" /\ w.gen = 1
       THEN LET x == [w EXCEPT !.held = 0, !.ticket = <<>>, !.pinned = FALSE,
                               !.retired = Append(w.retired,<<"pin",EffectKey(j,w),w.proof,w.decision>>)] IN
            IF CanRetry(x) THEN Write(j,[x EXCEPT !.pc = "queue"])
            ELSE Finish(j,x,IF x.gen >= GenCap THEN "generation-exhausted" ELSE "budget-exhausted")
       ELSE Write(j,[w EXCEPT !.late = (scenario = "A11"),
               !.projected = SubSeq(Archive,Len(Archive)-Window+1,Len(Archive)),
               !.pc = CASE scenario = "A11" -> "compete"
                         [] scenario = "A14" -> "renew"
                         [] OTHER -> "send"])
\* Results can arrive in either order. Generation 1 has already lost its lease.
Compete(j) ==
    /\ At(j,"compete")
    /\ LET w == jobs[j] IN
       \E g \in (IF w.staleRejected THEN {} ELSE {1}) \cup
                 (IF w.winner = 0 THEN {w.gen} ELSE {}) :
          IF g = w.gen \/ Fault = "stale"
          THEN Write(j,[w EXCEPT !.winner = g,
                       !.pc = IF w.staleRejected THEN "send" ELSE "compete"])
          ELSE Write(j,[w EXCEPT !.staleRejected = TRUE,
                       !.pc = IF w.winner # 0 THEN "send" ELSE "compete"])
Renew(j) ==
    /\ At(j,"renew") /\ jobs[j].ack /\ jobs[j].missed
    /\ Write(j,[jobs[j] EXCEPT !.renewed = TRUE, !.pc = "send"])
Send(j) ==
    /\ At(j,"send") /\ jobs[j].held = Reserve /\ jobs[j].ack
    /\ Write(j,[jobs[j] EXCEPT !.pc = IF scenario = "LostBill" THEN "unknown" ELSE "bill",
                             !.unknown = (scenario = "LostBill"), !.calls = @+1])
RecoverBill(j) ==
    /\ At(j,"unknown")
    /\ Write(j,[jobs[j] EXCEPT !.pc = "bill", !.unknown = FALSE])
Settle(j) ==
    /\ At(j,"bill") /\ jobs[j].held = Reserve
    /\ LET w == [jobs[j] EXCEPT !.spent = @+1, !.held = 0,
                                !.ledger = Append(@,Charge(IF Fault = "settlement" /\ scenario = "LostBill"
                                    THEN [jobs[j].ticket EXCEPT !.call = 0] ELSE jobs[j].ticket)),
                                !.ticket = <<>>,
                                !.round = @+1, !.pc = IF variant = "automatic" THEN "policyTool" ELSE "approveTool"] IN
        IF scenario \in {"A02","Script"} THEN Finish(j,w,"no-live")
        ELSE Write(j,[w EXCEPT !.live = TRUE])
ToolInput(j,w) ==
    IF scenario # "A04" \/ w.rejected THEN Call(j,w)
    ELSE IF variant = "wrong-args" THEN [Call(j,w) EXCEPT ![3] = "different"]
    ELSE [Call(j,w) EXCEPT ![1][3] = w.gen - 1]
BindTool(j,incoming,method) ==
    LET w == jobs[j] IN
    IF incoming # Call(j,w) /\ Fault # "approval"
    THEN Write(j,[w EXCEPT !.rejected = TRUE])
    ELSE Write(j,[w EXCEPT !.approval = incoming, !.pc = "execute",
                  !.method = method, !.scope = IF scenario = "A18" THEN "revoked" ELSE "current"])
ApproveTool(j) ==
    /\ At(j,"approveTool") /\ jobs[j].live
    /\ BindTool(j,ToolInput(j,jobs[j]),"manual")
AutoTool(j) ==
    /\ At(j,"policyTool") /\ jobs[j].live /\ variant = "automatic"
    /\ BindTool(j,Call(j,jobs[j]),"automatic")
Execute(j) ==
    /\ jobs[j].pc \in {"execute","duplicate"}
    /\ LET w == jobs[j] IN
       IF w.scope # "current" \/ w.approval # Call(j,w)
       THEN Finish(j,w,"scope-changed")
       ELSE IF w.approval \in w.effects /\ Fault # "duplicate"
       THEN Move(j,"child")
       ELSE /\ ~w.cancelled /\ w.pinned
            /\ Write(j,[w EXCEPT !.slot = TRUE, !.effects = @ \cup {w.approval},
                     !.launches = @+1,
                     !.pc = IF scenario = "A04" /\ w.pc = "execute" THEN "duplicate" ELSE "child"])
Cancel(j) ==
    /\ \/ At(j,"queue") /\ CancelHere("queued")
       \/ At(j,"child") /\ CancelHere("running")
       \/ At(j,"drain") /\ CancelHere("draining")
       \/ At(j,"seal") /\ CancelHere("seal")
       \/ At(j,"intent") /\ ~Found(j) /\ CancelHere("intent")
    /\ Write(j,[jobs[j] EXCEPT !.cancelled = TRUE, !.pc = "cleanup"])
Cleanup(j) ==
    /\ At(j,"cleanup") /\ Finish(j,jobs[j],"cancelled")
Child(j) == At(j,"child") /\ ~CancelHere("running") /\ Move(j,"drain")
Drain(j) ==
    /\ At(j,"drain") /\ ~CancelHere("draining")
    /\ Write(j,[jobs[j] EXCEPT !.slot = FALSE,
           !.pc = IF scenario = "A03" THEN "suspend" ELSE "compare"])
Suspend(j) ==
    /\ At(j,"suspend") /\ Write(j,[jobs[j] EXCEPT !.paused = TRUE, !.pc = "resume"])
Repair(j) ==
    /\ At(j,"resume")
    /\ IF jobs[j].round >= RoundLimit THEN Finish(j,jobs[j],"exhausted")
       ELSE IF jobs[j].spent + Reserve > Budget THEN Finish(j,jobs[j],"budget-exhausted")
       ELSE Write(j,Fund(j,[jobs[j] EXCEPT !.pc = "send",
                    !.approval = <<>>, !.reviewed = FALSE, !.proof = <<>>]))
Compare(j) ==
    /\ At(j,"compare")
    /\ CASE scenario = "A17" -> Finish(j,jobs[j],"diff-error")
         [] scenario = "A19" -> Finish(j,jobs[j],"separate-policy-review")
         [] OTHER -> Move(j,"review")
ReviewInput ==
    [present |-> variant # "missing", timely |-> variant # "slow",
     wellFormed |-> variant # "invalid", author |-> "builder", reviewer |-> IF variant = "self" THEN "builder" ELSE "reviewer"]
ReviewVerdict(r) ==
    IF ~r.present THEN "missing" ELSE IF ~r.timely THEN "slow"
    ELSE IF ~r.wellFormed THEN "invalid" ELSE IF r.author = r.reviewer /\ Fault # "self-review" THEN "self"
    ELSE "approved"
Review(j) ==
    /\ At(j,"review")
    /\ LET verdict == ReviewVerdict(ReviewInput)
           w == [jobs[j] EXCEPT !.reviewStatus = verdict] IN
       IF verdict # "approved" THEN Finish(j,w,"review-incomplete")
       ELSE Write(j,[w EXCEPT !.reviewed = TRUE, !.pc = "verify"])
Verify(j) ==
    /\ At(j,"verify")
    /\ LET w == jobs[j]
           p == Presented(j,w)
           x == [w EXCEPT !.checked = Tree(j,w), !.proof = p] IN
       IF EvidenceError(j,w,p) = "ok" \/ Fault = "trust"
       THEN Write(j,[x EXCEPT !.pc = "decide"])
       ELSE IF scenario = "A10" /\ w.round < RoundLimit THEN Write(j,[x EXCEPT !.pc = "resume"])
       ELSE Finish(j,x,EvidenceError(j,w,p))
Decide(j) ==
    /\ At(j,"decide")
    /\ LET d == ReleaseDecision(j,jobs[j]) IN
       Write(j,[jobs[j] EXCEPT !.pc = "seal",
             !.decision = IF scenario = "StaleDecision" THEN [d EXCEPT !.epoch = 0] ELSE d])
Seal(j) ==
    /\ At(j,"seal") /\ jobs[j].reviewed /\ jobs[j].live /\ ~jobs[j].cancelled /\ ~CancelHere("seal")
    /\ (scenario \notin {"Denied","CapRace"} \/ variant # "seal" \/ j = 1 \/ Index > 0)
    /\ IF jobs[j].decision # ReleaseDecision(j,jobs[j]) /\ Fault # "decision"
       THEN Finish(j,jobs[j],"stale-decision")
       ELSE IF jobs[j].parent # Index THEN RetryOrFinish(j,"seal")
       ELSE Write(j,[jobs[j] EXCEPT !.sealed = TRUE, !.pc = "intent"])
Remote(j,w) ==
    [digest |-> IF variant = "content" THEN << "changed" >> ELSE Digest(j,w),
     epoch |-> IF variant = "owner" THEN w.epoch+1 ELSE w.epoch,
     authorized |-> variant # "revoked", valid |-> variant # "expired",
     prior |-> IF scenario = "Feature" /\ variant = "occupied" THEN "existing" ELSE Before(w)]
DeliveryCheck(j,w) ==
    LET r == Remote(j,w) IN
    CASE r.digest # Digest(j,w) /\ Fault # "content" -> "content"
      [] r.epoch # w.epoch /\ Fault # "owner" -> "owner"
      [] ~r.authorized /\ Fault # "revoked" -> "revoked"
      [] ~r.valid /\ Fault # "expired" -> "expired"
      [] EffectKind = "create-branch" /\ Destination = Manifest.target -> "default"
      [] r.prior # Before(w) /\ Fault # "occupied" -> "occupied"
      [] OTHER -> "ok"
\* Two attempts on one ref can both seal. Only the remote CAS serializes them.
Deliver(j) ==
    /\ At(j,"intent") /\ ~Found(j) /\ ~jobs[j].cancelled /\ ~CancelHere("intent")
    /\ IF scenario \in {"Denied","CapRace"} /\ j = 1 /\ Index = 0 THEN
         (IF variant = "seal" THEN At(2,"seal") ELSE At(2,"intent")) ELSE TRUE
    /\ (scenario \notin {"Denied","CapRace"} \/ j # 2 \/ Index > 0)
    /\ (scenario # "A15" \/ Index > 0 \/ \A a \in DOMAIN jobs : At(a,"intent"))
    /\ IF jobs[j].parent # Index /\ Fault # "parent"
       THEN RetryOrFinish(j,"delivery")
       ELSE IF DeliveryCheck(j,jobs[j]) # "ok" THEN Finish(j,jobs[j],DeliveryCheck(j,jobs[j]))
       ELSE IF scenario = "LostReply" /\ variant \in {"absent","mismatch"}
       THEN Write(j,[jobs[j] EXCEPT !.lost = TRUE, !.pc = "rediscover"])
       ELSE /\ commits' = Append(commits,[job |-> j, snapshot |-> jobs[j],
                       effect |-> EffectKey(j,jobs[j]), observed |-> Remote(j,jobs[j])])
            /\ UNCHANGED jobs
Acknowledge(j) ==
    /\ At(j,"intent") /\ Found(j)
    /\ Write(j,[jobs[j] EXCEPT !.lost = ((scenario = "LostReply" \/ (scenario = "Feature" /\ variant = "lost"))),
                      !.pc = IF (scenario = "LostReply" \/ (scenario = "Feature" /\ variant = "lost")) THEN "rediscover" ELSE "audit"])
Rediscover(j) ==
    /\ At(j,"rediscover")
    /\ IF Matched(j) THEN Move(j,"audit")
       ELSE IF scenario = "LostReply" /\ variant \in {"absent","mismatch"}
       THEN Finish(j,jobs[j],"unresolved")
       ELSE FALSE
Audit(j) ==
    /\ At(j,"audit") /\ Matched(j)
    /\ IF scenario = "A16" /\ ~jobs[j].auditFailed
       THEN Write(j,[jobs[j] EXCEPT !.auditFailed = TRUE, !.pc = "rediscover"])
       ELSE Write(j,[jobs[j] EXCEPT !.audit = TRUE, !.subscription = TRUE, !.pc = "watch"])
Watch(j) ==
    /\ At(j,"watch")
    /\ IF scenario = "A20"
       THEN Write(j,[jobs[j] EXCEPT !.observed = TRUE, !.frozen = TRUE, !.pc = "rollback"])
       ELSE Finish(j,[jobs[j] EXCEPT !.observed = TRUE],"accepted")
Rollback(j) == At(j,"rollback") /\ jobs[j].frozen /\ Finish(j,jobs[j],"rolled-back")
Advance(j) ==
    Accept(j) \/ Repeat(j) \/ Conflict(j) \/ Authorize(j) \/ Poll(j) \/ Grant(j)
    \/ Claim(j) \/ Pin(j) \/ Compete(j) \/ Renew(j) \/ Send(j) \/ RecoverBill(j) \/ Settle(j) \/ ApproveTool(j)
    \/ Execute(j) \/ AutoTool(j) \/ Cancel(j) \/ Cleanup(j) \/ Child(j) \/ Drain(j)
    \/ Suspend(j) \/ Repair(j) \/ Compare(j) \/ Review(j) \/ Verify(j) \/ Decide(j) \/ Seal(j)
    \/ Deliver(j) \/ Acknowledge(j) \/ Rediscover(j) \/ Audit(j) \/ Watch(j) \/ Rollback(j)
Complete == \A j \in DOMAIN jobs : At(j,"terminal")
LifeNext == (\E j \in DOMAIN jobs : Advance(j)) \/ (Complete /\ UNCHANGED v)
Next == UNCHANGED <<scenario,variant,fleet,rollout>> /\ LifeNext
Spec == Init /\ [][Next]_v /\ WF_v(Next)
ThreeInit == /\ fleet = 0 /\ rollout = 0 /\ scenario = "Parallel" /\ variant = "normal"
             /\ jobs = [j \in 1..3 |-> Empty] /\ commits = <<>>
ThreeSpec == ThreeInit /\ [][Next]_v /\ WF_v(Next)
\* Three competitors in every contention driver and variant, including deep retry caps.
ContentionInit == /\ fleet = 0 /\ rollout = 0 /\ scenario \in {"Parallel","A15","Denied","CapRace"}
                  /\ variant \in Choices(scenario)
                  /\ jobs = [j \in 1..3 |-> Empty] /\ commits = <<>>
ContentionSpec == ContentionInit /\ [][Next]_v /\ WF_v(Next)
\* Four competitors with the standard caps.
FourInit == /\ fleet = 0 /\ rollout = 0 /\ scenario = "Parallel" /\ variant = "normal"
            /\ jobs = [j \in 1..4 |-> Empty] /\ commits = <<>>
FourSpec == FourInit /\ [][Next]_v /\ WF_v(Next)
Progress == <>Complete
JobIds == 1..4
Recovered == \A j \in JobIds : Found(j) ~> (IF j \in DOMAIN jobs THEN jobs[j].audit ELSE FALSE)
TypeOK ==
    /\ scenario \in Drivers /\ variant \in Choices(scenario)
    /\ fleet = 0 /\ rollout = 0
    /\ \A j \in DOMAIN jobs : LET w == jobs[j] IN
         /\ w.pc \in {"request","repeat","conflict","authorize","poll","queue","claim","pin","compete",
                      "renew","send","unknown","bill","approveTool","policyTool","execute","duplicate",
                      "child","drain","cleanup","suspend","resume","compare","review","verify","decide",
                      "seal","intent","rediscover","audit","watch","rollback","terminal"}
         /\ w.body \in Nat /\ w.admittedBy \in Nat /\ w.decisions \in Nat
         /\ w.gen \in Nat /\ w.parent \in Nat /\ w.epoch \in Nat
         /\ w.held \in Nat /\ w.spent \in Nat /\ w.calls \in Nat
         /\ w.launches \in Nat /\ w.round \in Nat /\ w.winner \in Nat
         /\ {w.replayed,w.conflict,w.ack,w.missed,w.unknown,w.live,w.paused,w.rejected,
             w.slot,w.cancelled,w.pinned,w.quarantined,w.staleRejected,w.late,w.reviewed,
             w.sealed,w.audit,w.subscription,w.lost,w.auditFailed,w.renewed,w.observed,w.frozen} \subseteq BOOLEAN
         /\ w.scope \in {"current","revoked"}
         /\ w.method \in {"unset","manual","automatic"}
         /\ w.reviewStatus \in {"pending","approved","missing","slow","invalid","self"}
BudgetSafe ==
    \A j \in DOMAIN jobs : LET w == jobs[j] IN
       /\ w.held + w.spent <= Budget /\ w.held \in {0,Reserve}
       /\ w.calls = w.spent + (IF w.pc \in {"bill","unknown"} THEN 1 ELSE 0)
       /\ (w.unknown => w.held = Reserve)
       /\ w.ticket = (IF w.held = Reserve THEN Ticket(j,w,w.round+1) ELSE <<>>)
       /\ (w.round > 0 => w.ledger[Len(w.ledger)] = Charge(Ticket(j,w,w.round)))
       /\ Cardinality({w.ledger[k].ticket : k \in DOMAIN w.ledger}) = Len(w.ledger)
       /\ Len(w.ledger) = w.spent /\ w.decisions <= 1 /\ w.gen <= GenCap
       /\ (w.pc = "queue" => CanRetry(w) /\ w.held = 0 /\ ~w.pinned /\ ~w.sealed /\ w.proof = <<>>)
       /\ (w.reason = "generation-exhausted" => w.gen = GenCap /\ Len(w.retired) = GenCap)
       /\ (w.reason = "budget-exhausted" => w.gen < GenCap /\ w.spent + Reserve > Budget)
       /\ w.round <= RoundLimit
       /\ (w.pc = "terminal" => (w.held = 0 /\ ~w.slot /\ ~w.pinned))
ToolSafety ==
    \A j \in DOMAIN jobs : LET w == jobs[j] IN
       /\ (w.slot => w.pc \in {"child","drain","cleanup","duplicate"})
       /\ (w.cancelled => w.pc \in {"cleanup","terminal"})
       /\ Cardinality(w.effects) = w.launches /\ w.launches <= w.spent
       /\ (w.winner # 0 => w.winner = w.gen)
       /\ (w.pc = "execute" /\ w.scope = "current" => w.approval = Call(j,w))
       /\ (w.pc = "send" => w.ack /\ w.pinned /\ w.held = Reserve)
       /\ (w.calls > 0 /\ w.ack => Len(w.projected) <= Window)
       /\ (w.pc \in {"child","drain","duplicate"} =>
           w.live /\ w.approval = Call(j,w) /\ w.approval \in w.effects)
ReleaseSafe ==
    /\ Cardinality({commits[k].job : k \in 1..Index}) = Index
    /\ \A k \in 1..Index :
         LET j == commits[k].job
             w == commits[k].snapshot IN
           /\ w.decision = ReleaseDecision(j,w)
           /\ ReviewInput.author # ReviewInput.reviewer
           /\ w.decisions = 1 /\ commits[k].effect = EffectKey(j,w)
           /\ Len(w.ledger) > 0 /\ w.ledger[Len(w.ledger)] = Charge(Ticket(j,w,w.round))
           /\ commits[k].observed = [digest |-> Digest(j,w),epoch |-> w.epoch,
                   authorized |-> TRUE, valid |-> TRUE, prior |-> Before(w)]
           /\ (EffectKind = "create-branch" => Destination # Manifest.target)
           /\ w.parent = k-1 /\ w.sealed /\ w.reviewStatus = "approved" /\ w.live /\ w.reviewed
           /\ w.pinned /\ ~w.cancelled /\ w.scope = "current"
           /\ w.gen = jobs[j].gen /\ w.epoch = jobs[j].epoch
           /\ w.checked = Tree(j,w) /\ w.proof = Receipt(j,w)
           /\ Call(j,w) \in w.effects /\ w.held = 0 /\ w.spent > 0
    /\ \A j \in DOMAIN jobs :
         /\ (jobs[j].audit => Matched(j))
         /\ (jobs[j].reason \in {"accepted","rolled-back"} =>
             jobs[j].audit /\ jobs[j].subscription /\ jobs[j].observed)
Expected(s) == CASE s = "StaleFirst" -> "stale-revision"
                 [] s = "Authority" -> variant
                 [] s = "Feature" /\ variant \in {"default","occupied"} -> variant
                 [] s \in {"A02","Script"} -> "no-live"
                 [] s = "A03" -> "exhausted"
                 [] s = "A06" -> "cancelled"
                 [] s = "A07" -> "review-incomplete"
                 [] s \in {"A08","A09"} -> variant
                 [] s = "StaleDecision" -> "stale-decision"
                 [] s = "A10" -> "failed-repair"
                 [] s = "A12" -> "changed-image"
                 [] s = "A17" -> "diff-error"
                 [] s = "A18" -> "scope-changed"
                 [] s = "A19" -> "separate-policy-review"
                 [] s = "A20" -> "rolled-back"
                 [] s = "Wire" -> "bad-frame"
                 [] s = "LostReply" /\ variant \in {"absent","mismatch"} -> "unresolved"
                 [] OTHER -> "accepted"
Contention == {"Parallel","A15","Denied","CapRace"}
LoserReasons == {"generation-exhausted","budget-exhausted"}
\* The scripted drivers fix the interleaving for two jobs, and Parallel was
\* calibrated for three. Their exact oracle applies only to those instances.
ReferenceInstance ==
    /\ Budget \in {2,4} /\ GenCap \in {1,2}
    /\ Cardinality(DOMAIN jobs) <= (IF scenario = "Parallel" THEN 3 ELSE 2)
    /\ (scenario \in {"A15","Denied","CapRace"} => Cardinality(DOMAIN jobs) = 2)
\* Holds for any number of competing jobs and any caps.
GenericOutcome ==
    /\ \A j \in DOMAIN jobs :
        /\ IF scenario \in Contention
           THEN /\ jobs[j].reason \in {"accepted"} \cup LoserReasons
                /\ jobs[j].reason \in LoserReasons =>
                     /\ Len(jobs[j].retired) >= 1 /\ jobs[j].spent >= 1
                     /\ jobs[j].retired[Len(jobs[j].retired)][1] \in {"seal","delivery"}
                /\ scenario = "Denied" /\ jobs[j].reason \in LoserReasons => jobs[j].reason = "budget-exhausted"
                /\ scenario = "CapRace" /\ jobs[j].reason \in LoserReasons => jobs[j].reason = "generation-exhausted"
           ELSE jobs[j].reason = Expected(scenario)
        /\ Found(j) = (jobs[j].reason \in {"accepted","rolled-back"})
        /\ (scenario \in Cases => jobs[j].reason \in Values(Acceptance[scenario].reasons))
    /\ (scenario \in Contention => Index >= 1)
    /\ (scenario = "A15" => \A k \in 2..Index : commits[k].snapshot.gen >= 2)
ReferenceOutcome ==
      /\ \A j \in DOMAIN jobs :
          /\ IF scenario \in {"Denied","CapRace"} /\ j = 2 THEN
                 /\ jobs[j].reason = (IF scenario = "Denied" THEN "budget-exhausted" ELSE "generation-exhausted")
                 /\ jobs[j].retired[1][1] = variant /\ jobs[j].spent = 1 /\ ~Found(j)
             ELSE IF scenario = "Parallel" /\ ~Found(j) THEN
                 /\ Index = 2 /\ Cardinality(DOMAIN jobs) = 3
                 /\ jobs[j].reason = "generation-exhausted" /\ jobs[j].spent = 2
             ELSE jobs[j].reason = Expected(scenario)
          /\ Found(j) = (jobs[j].reason \in {"accepted","rolled-back"})
          /\ (scenario \in Cases => jobs[j].reason \in Values(Acceptance[scenario].reasons))
      /\ LET w == jobs[1] IN
          CASE scenario = "A01" -> w.replayed /\ w.decisions = 1 /\ w.conflict /\ w.body = 1 /\ Index = 1
            [] scenario \in {"A02","Script"} -> ~w.live /\ w.effects = {}
            [] scenario = "A03" -> w.paused /\ w.method = variant /\ w.round = RoundLimit /\ w.spent = RoundLimit
            [] scenario = "A04" -> w.rejected /\ Cardinality(w.effects) = 1
            [] scenario = "A05" -> w.projected = <<Archive[2],Archive[3]>> /\ Len(Archive) = 3
            [] scenario = "A06" -> w.cancelled /\ ~w.slot /\ ~w.pinned
            [] scenario = "A07" -> ~w.reviewed /\ w.reviewStatus = variant
            [] scenario \in {"A08","A09"} -> w.proof # Receipt(1,w)
            [] scenario = "A10" -> w.checked = Tree(1,w) /\ w.round = RoundLimit
            [] scenario = "A11" -> w.gen = 2 /\ w.late /\ w.staleRejected /\ w.winner = 2 /\ Cardinality(w.effects) = 1
            [] scenario = "A12" -> w.quarantined /\ w.calls = 0
            [] scenario = "A13" -> w.epoch = 2 /\ w.gen = 2 /\ w.ack
            [] scenario = "A14" -> w.missed /\ w.ack /\ w.renewed
            [] scenario = "A15" -> Index = 2 /\ commits[2].snapshot.gen = 2
            [] scenario = "StaleFirst" -> w.decisions = 0 /\ w.calls = 0
            [] ((scenario = "LostReply" /\ variant = "found") \/ (scenario = "Feature" /\ variant = "lost")) -> w.lost /\ w.audit /\ Index = 1
            [] scenario = "LostReply" /\ variant \in {"absent","mismatch"} -> w.lost /\ ~w.audit /\ ~Found(1) /\ Index = 0
            [] scenario = "A16" -> w.auditFailed /\ w.audit /\ w.subscription /\ Index = 1
            [] scenario = "A17" -> w.proof = <<>>
            [] scenario = "A18" -> w.effects = {} /\ w.scope = "revoked"
            [] scenario = "A19" -> ~w.sealed
            [] scenario = "A20" -> w.frozen /\ w.observed /\ w.audit
            [] scenario = "Wire" -> w.body = 0 /\ w.gen = 0
            [] OTHER -> TRUE
Outcome ==
    Complete => /\ GenericOutcome
                /\ (ReferenceInstance => ReferenceOutcome)


\* ---------------- Dependency joins and immutable authorized reads -----
\* Nodes 1 and 2 are independent. Node 3 consumes both results. Cache keys
\* stand for fully scoped actions with known inputs. The read trial targets
\* object 1. Revocation forbids new reads; a preexisting immutable pin survives.
GNodes == {1,2,3}
GDeps(n) == IF variant = "three-ready" THEN {} ELSE IF n = 3 THEN {1,2} ELSE {}
GCap == IF variant = "one-slot" THEN 1 ELSE 2
GScope == <<"tenant-a","repo-a">>
GKey(n) == <<GScope,n,"digest","toolchain","policy">>
GEmpty == [epoch |-> 1, running |-> {}, done |-> {}, retired |-> {},
  owner |-> [n \in GNodes |-> 0], joins |-> [n \in GNodes |-> 0],
  duplicates |-> {}, staleAccepted |-> {}, authorized |-> TRUE,
  cache |-> {}, pin |-> "none", bytes |-> "digest",
  denied |-> FALSE, attempted |-> FALSE, quarantine |-> FALSE, exposed |-> FALSE]
GInit == /\ scenario = "scheduler" /\ variant \in {"duplicate","recover","read","one-slot","three-ready"}
         /\ jobs = <<>> /\ commits = <<>> /\ rollout = 0 /\ fleet = GEmpty
GReady(n) == (GDeps(n) \subseteq fleet.done \/ Fault = "early")
             /\ n \notin (fleet.done \cup fleet.running)
GGrant(n) == /\ GReady(n) /\ (Fault = "capacity-admission" \/ Cardinality(fleet.running) < GCap)
             /\ fleet' = [fleet EXCEPT !.running = @ \cup {n}, !.owner[n] = fleet.epoch]
GResult(n,e) ==
    LET current == n \in fleet.running /\ fleet.owner[n] = e /\ fleet.epoch = e IN
      IF current
      THEN fleet' = [fleet EXCEPT !.running = @ \ {n}, !.done = @ \cup {n},
             !.joins[n] = @+1, !.cache = @ \cup {GKey(n)}]
      ELSE IF e # fleet.epoch
      THEN fleet' = [fleet EXCEPT !.retired = @ \ {n},
             !.staleAccepted = IF Fault = "stale-commit" THEN @ \cup {n} ELSE @]
      ELSE fleet' = [fleet EXCEPT !.duplicates = @ \cup {n},
             !.joins[n] = IF Fault = "repeat-join" THEN @+1 ELSE @]
GCommit(n) == n \in fleet.running /\ GResult(n,fleet.owner[n])
GDuplicateJoin(n) ==
    /\ variant = "duplicate" /\ n \in (fleet.done \ fleet.duplicates)
    /\ GResult(n,fleet.epoch)
GRecover ==
    /\ variant = "recover" /\ fleet.epoch = 1 /\ fleet.running # {}
    /\ fleet' = [fleet EXCEPT !.epoch = 2, !.retired = fleet.running,
                 !.running = {}, !.owner = [n \in GNodes |-> 0]]
GRetiredResult(n) == n \in fleet.retired /\ GResult(n,1)
GRead ==
    /\ variant = "read" /\ GKey(1) \in fleet.cache /\ ~fleet.quarantine
    /\ IF fleet.authorized
       THEN /\ fleet.pin = "none" /\ fleet' = [fleet EXCEPT !.pin = fleet.bytes]
       ELSE /\ ~fleet.attempted
            /\ fleet' = [fleet EXCEPT !.attempted = TRUE,
                       !.denied = (Fault # "unauthorized-read"),
                       !.exposed = (Fault = "unauthorized-read")]
GRevoke ==
    /\ variant = "read" /\ fleet.authorized
    /\ fleet' = [fleet EXCEPT !.authorized = FALSE]
GReplace ==
    /\ variant = "read" /\ fleet.pin # "none" /\ ~fleet.quarantine
    /\ fleet' = [fleet EXCEPT !.quarantine = TRUE,
            !.bytes = IF Fault = "mutable" THEN "changed" ELSE @]
GAllDone == fleet.done = GNodes
GNext ==
    /\ UNCHANGED <<scenario,variant,jobs,commits,rollout>>
    /\ ((\E n \in GNodes : GGrant(n) \/ GCommit(n) \/ GDuplicateJoin(n) \/ GRetiredResult(n))
         \/ GRead \/ GRevoke \/ GRecover \/ GReplace \/ (GAllDone /\ UNCHANGED fleet))
GraphSpec == GInit /\ [][GNext]_v /\ WF_v(GNext)
GTypeOK ==
    /\ scenario = "scheduler" /\ jobs = <<>> /\ commits = <<>> /\ rollout = 0
    /\ fleet.epoch \in {1,2} /\ fleet.running \subseteq GNodes /\ fleet.done \subseteq GNodes
    /\ fleet.retired \subseteq GNodes /\ fleet.duplicates \subseteq GNodes /\ fleet.staleAccepted \subseteq GNodes
    /\ fleet.owner \in [GNodes -> 0..2] /\ fleet.joins \in [GNodes -> Nat]
    /\ {fleet.authorized,fleet.denied,fleet.attempted,fleet.quarantine,fleet.exposed} \subseteq BOOLEAN
    /\ fleet.pin \in {"none","digest","changed"} /\ fleet.bytes \in {"digest","changed"}
GJoinExactlyOnce == \A n \in GNodes :
    fleet.joins[n] = (IF n \in fleet.done THEN 1 ELSE 0)
GFenced == fleet.staleAccepted = {} /\ \A n \in fleet.running : fleet.owner[n] = fleet.epoch
GCapacity == Cardinality(fleet.running) <= GCap /\ fleet.running \cap fleet.done = {}
GDependencies == \A n \in fleet.running \cup fleet.done : GDeps(n) \subseteq fleet.done
GAuthorized == ~fleet.exposed /\ (fleet.attempted => fleet.denied)
GImmutable == fleet.pin # "none" =>
               (fleet.pin = fleet.bytes /\ GKey(1) \in fleet.cache /\ fleet.bytes = "digest")
GEventuallyDone == <>GAllDone

\* ---------------- Incumbent evaluation and controlled promotion ---------
\* Milestone evidence is supplied by external checks. The model orders and
\* binds it. The illustrative inputs below are NOT empirical observations.
LunaStages == <<"M0","M1","M2","M3","M4","M5","M6","M7","M8">>
ASSUME Values(LunaStages) = DOMAIN Roadmap
LunaTrial(x) ==
   [kernel_us |-> IF x = "slowKernel" THEN 100 ELSE 99,
    dispatch_ms |-> IF x = "slowDispatch" THEN 10 ELSE 9,
    allocations |-> IF x = "heap" THEN 1 ELSE 0,
    quality_equal |-> x # "quality", coverage_equal |-> x # "coverage",
    accepted_changes |-> IF x = "empty" THEN 0 ELSE 2,
    input_tokens |-> IF x = "tokens" THEN 141 ELSE 140,
    baseline_tokens |-> 100, baseline_accepted |-> 1]
LunaRolloutInit ==
    /\ scenario = "promotion"
    /\ variant \in {"pass","missing","untrusted","protected","test-failed",
                    "slowKernel","slowDispatch","tokens","empty","heap",
                    "quality","coverage","regression","cost","failed-attestation","missing-attestation",
                    "wrong-candidate-attestation","untrusted-attestation"}
    /\ jobs = <<>> /\ commits = <<>> /\ fleet = 0
    /\ rollout = [stage |-> 0, phase |-> "gate", evidence |-> <<>>,
         incumbent |-> "v0", previous |-> "v0", baseline |-> "v0",
         candidate |-> "v1", evaluator |-> IF variant = "untrusted" THEN "v1" ELSE "v0",
         protected |-> variant # "protected", tested |-> FALSE, shadow |-> FALSE,
         approved |-> FALSE, frozen |-> FALSE, inflight |-> 0, drained |-> FALSE,
         trial |-> LunaTrial(variant)]
LunaTrialPass ==
   LET t == rollout.trial IN
    /\ t.kernel_us < Targets[1].value /\ t.allocations = 0
    /\ t.dispatch_ms < Targets[2].value
    /\ t.quality_equal /\ t.coverage_equal
    /\ t.accepted_changes > 0 /\ t.baseline_accepted > 0 /\ t.baseline_tokens > 0
    /\ t.input_tokens * t.baseline_accepted * 100 <=
       t.baseline_tokens * t.accepted_changes * (100 - Targets[3].value)
LunaIndependent == rollout.evaluator = rollout.previous /\ rollout.evaluator # rollout.candidate
LunaRolloutComplete == rollout.phase \in {"done","rolledback","rejected"}
\* Each milestone is bound to an independently attested, typed evidence tuple;
\* the roadmap prose is descriptive metadata and never satisfies a gate.
LunaAttestation(i) == [milestone |-> LunaStages[i], candidate |-> IF variant = "wrong-candidate-attestation" THEN "v0" ELSE rollout.candidate,
    baseline |-> rollout.baseline, checkId |-> <<"check",i>>,
    result |-> IF variant = "failed-attestation" THEN "fail" ELSE "pass",
    artifactDigest |-> IF variant = "missing-attestation" THEN <<>> ELSE <<"sha256",i>>,
    verifier |-> IF variant = "untrusted-attestation" THEN rollout.candidate ELSE "independent-ci"]
LunaGate(i) == LunaAttestation(i)
LunaEvidenceValid(i,e) ==
    /\ e.milestone = LunaStages[i] /\ e.candidate = rollout.candidate
    /\ e.baseline = rollout.baseline /\ e.checkId = <<"check",i>>
    /\ e.result = "pass" /\ e.artifactDigest = <<"sha256",i>>
    /\ e.verifier = "independent-ci"
LunaMilestone ==
    /\ rollout.phase = "gate" /\ rollout.stage < 9
    /\ LET i == rollout.stage + 1 IN
         IF (variant = "missing" /\ i = 5) \/ (~LunaEvidenceValid(i,LunaGate(i)) /\ Fault # variant)
         THEN rollout' = [rollout EXCEPT !.phase = "rejected"]
         ELSE rollout' = [rollout EXCEPT !.stage = i, !.evidence = Append(@,LunaGate(i)),
                   !.phase = IF i = 9 THEN "test" ELSE "gate"]
LunaTest ==
    /\ rollout.phase = "test"
    /\ rollout' = [rollout EXCEPT !.tested = (variant # "test-failed"), !.phase = "shadow"]
LunaShadow ==
    /\ rollout.phase = "shadow"
    /\ rollout' = [rollout EXCEPT !.shadow = TRUE, !.phase = "decide"]
LunaPromote ==
    /\ rollout.phase = "decide"
    /\ IF (LunaIndependent \/ Fault = "self") /\ rollout.protected /\
          rollout.tested /\ rollout.shadow /\ (LunaTrialPass \/ Fault = "ignoreMetrics")
       THEN rollout' = [rollout EXCEPT !.incumbent = rollout.candidate, !.approved = TRUE,
                         !.phase = "watch", !.inflight = 2]
       ELSE rollout' = [rollout EXCEPT !.phase = "rejected"]
LunaObserve ==
    /\ rollout.phase = "watch"
    /\ IF variant \in {"regression","cost"}
       THEN rollout' = [rollout EXCEPT !.phase = "frozen", !.frozen = TRUE]
       ELSE rollout' = [rollout EXCEPT !.phase = "done", !.inflight = 0]
LunaDrain ==
    /\ rollout.phase = "frozen" /\ rollout.inflight > 0
    /\ rollout' = [rollout EXCEPT !.inflight = @ - 1, !.drained = (rollout.inflight = 1)]
LunaRollback ==
    /\ rollout.phase = "frozen" /\ (rollout.drained \/ Fault = "skipDrain")
    /\ rollout' = [rollout EXCEPT !.incumbent = rollout.previous, !.phase = "rolledback"]
LunaRolloutStep ==
    /\ UNCHANGED <<scenario, variant, jobs, commits, fleet>>
    /\ (LunaMilestone \/ LunaTest \/ LunaShadow \/ LunaPromote \/ LunaObserve
        \/ LunaDrain \/ LunaRollback \/ (LunaRolloutComplete /\ UNCHANGED rollout))
LunaRolloutSpec == LunaRolloutInit /\ [][LunaRolloutStep]_v /\ WF_v(LunaRolloutStep)
LunaTypeOK ==
    /\ scenario = "promotion" /\ jobs = <<>> /\ commits = <<>> /\ fleet = 0
    /\ rollout.stage \in 0..9 /\ rollout.inflight \in 0..2
    /\ rollout.phase \in {"gate","test","shadow","decide","watch","frozen","done","rolledback","rejected"}
    /\ rollout.incumbent \in {"v0","v1"} /\ rollout.previous = "v0" /\ rollout.baseline = "v0"
    /\ rollout.candidate = "v1" /\ rollout.evaluator \in {"v0","v1"}
    /\ {rollout.protected,rollout.tested,rollout.shadow,rollout.approved,rollout.frozen,rollout.drained} \subseteq BOOLEAN
LunaBaselineContinuity ==
    /\ rollout.baseline = rollout.previous /\ rollout.previous = "v0"
    /\ Len(rollout.evidence) = rollout.stage
    /\ \A i \in 1..rollout.stage : rollout.evidence[i] = LunaGate(i) /\ LunaEvidenceValid(i,rollout.evidence[i])
LunaPromotionGate ==
    rollout.approved => (rollout.stage = 9 /\ rollout.tested /\ rollout.protected
                        /\ rollout.shadow /\ LunaIndependent /\ LunaTrialPass)
LunaRollbackSafe ==
    rollout.phase = "rolledback" => (rollout.frozen /\ rollout.drained /\
              rollout.inflight = 0 /\ rollout.incumbent = rollout.previous)
LunaOutcome ==
    LunaRolloutComplete =>
        IF variant = "pass" THEN rollout.phase = "done" /\ rollout.incumbent = "v1"
        ELSE IF variant \in {"regression","cost"} THEN rollout.phase = "rolledback"
        ELSE rollout.phase = "rejected" /\ ~rollout.approved /\ rollout.incumbent = "v0"
LunaRolloutProgress == <>LunaRolloutComplete

\* ---------------- Operator evidence and revision isolation -------------
\* A disposable fixture has a different destination and verdict from a release.
\* These are symbolic evidence records. No operating system commands are run.
ETree == "fixed-tree"
EParent == "broken-parent"
EHistorical == DocRunbook.inspect_the_evidence.fixture[1].value
EHybridModes == {"hybrid","wrong-tree","changed-test","drift","empty-history","missing-tool","empty-original","wrong-retest","early-error"}
EInitial == [phase |-> "ready", listed |-> FALSE, inference |-> FALSE,
     provider |-> "unset", toolMode |-> "none", liveWitness |-> FALSE,
     hybridWitness |-> FALSE, branch |-> FALSE, tree |-> EParent, receipt |-> "none",
     checked |-> FALSE, source |-> Revision, transcript |-> <<>>, restored |-> <<>>,
     decisions |-> 0, pendingStarts |-> 0, replayed |-> FALSE, tested |-> "none",
     verdict |-> "pending"]
EInit ==
    /\ scenario = "runbook"
    /\ variant \in EHybridModes \cup {"live","replay","listing","archive"}
    /\ jobs = <<>> /\ commits = <<>> /\ fleet = 0 /\ rollout = EInitial
EMove(p) == rollout' = [rollout EXCEPT !.phase = p]
EFinish(r) == rollout' = [rollout EXCEPT !.phase = "done", !.verdict = r]
EDoctor == rollout.phase = "ready" /\ EMove("doctor")
EBuild == rollout.phase = "doctor" /\ EMove("built")
EListProvider == rollout.phase = "built" /\
    rollout' = [rollout EXCEPT !.listed = TRUE, !.phase = "listed"]
ESelect ==
    /\ rollout.phase = "listed"
    /\ CASE variant = "listing" -> EFinish("readiness-only")
         [] variant = "archive" ->
            rollout' = [rollout EXCEPT !.source = EHistorical, !.phase = "check-source"]
         [] variant = "replay" ->
            rollout' = [rollout EXCEPT !.toolMode = "script", !.phase = "done", !.verdict = "replay"]
         [] variant = "early-error" -> EFinish("setup-error")
         [] OTHER -> rollout' = [rollout EXCEPT !.inference = TRUE, !.provider = "Qwen-live",
                          !.transcript = IF variant = "empty-original" THEN <<>> ELSE <<[kind |-> "request", id |-> "req-1", args |-> <<"task">>, observation |-> "accepted"], [kind |-> "assistant", id |-> "msg-1", args |-> <<>>, observation |-> "tool-call"]>>, !.phase = "inferred"]
ECheckSource == rollout.phase = "check-source" /\
      EFinish(IF rollout.source = Revision \/ Fault = "archive" THEN "live" ELSE "historical")
EInfer ==
    /\ rollout.phase = "inferred"
    /\ IF variant = "live"
       THEN rollout' = [rollout EXCEPT !.toolMode = "model", !.liveWitness = TRUE,
                          !.phase = "done", !.verdict = "live"]
       ELSE rollout' = [rollout EXCEPT !.toolMode = "script", !.phase = "verify",
                 !.transcript = IF Fault = "empty-history" \/ variant = "empty-original" THEN <<>> ELSE IF Fault = "drop-all-tools" THEN @ ELSE @ \o (IF variant = "missing-tool"
                    THEN <<[kind |-> "tool", id |-> "read-1", args |-> <<"tree">>, observation |-> "read-ok"], [kind |-> "tool", id |-> "test-1", args |-> <<"suite">>, observation |-> "pass"], [kind |-> "terminal", id |-> "end-1", args |-> <<>>, observation |-> "ok"]>>
                    ELSE <<[kind |-> "tool", id |-> "read-1", args |-> <<"tree">>, observation |-> "read-ok"], [kind |-> "tool", id |-> "apply-1", args |-> <<"patch">>, observation |-> "applied"], [kind |-> "tool", id |-> "test-1", args |-> <<"suite">>, observation |-> "pass"], [kind |-> "tool", id |-> "publish-1", args |-> <<"branch">>, observation |-> "published"], [kind |-> "terminal", id |-> "end-1", args |-> <<>>, observation |-> "ok"]>>),
                 !.receipt = IF variant = "wrong-tree" THEN EParent ELSE ETree]
ETranscriptComplete(t) ==
    /\ Len(t) = 7
    /\ t[1].kind = "request" /\ t[1].id = "req-1" /\ t[1].args = <<"task">> /\ t[1].observation = "accepted"
    /\ t[2].kind = "assistant" /\ t[2].id = "msg-1" /\ t[2].args = <<>> /\ t[2].observation = "tool-call"
    /\ t[3].kind = "tool" /\ t[3].id = "read-1" /\ t[3].args = <<"tree">> /\ t[3].observation = "read-ok"
    /\ t[4].kind = "tool" /\ t[4].id = "apply-1" /\ t[4].args = <<"patch">> /\ t[4].observation = "applied"
    /\ t[5].kind = "tool" /\ t[5].id = "test-1" /\ t[5].args = <<"suite">> /\ t[5].observation = "pass"
    /\ t[6].kind = "tool" /\ t[6].id = "publish-1" /\ t[6].args = <<"branch">> /\ t[6].observation = "published"
    /\ t[7].kind = "terminal" /\ t[7].id = "end-1" /\ t[7].args = <<>> /\ t[7].observation = "ok"
\* A disposable branch can exist before restart. Only EVerdict can award a witness.
EVerify ==
    /\ rollout.phase = "verify"
    /\ IF ~ETranscriptComplete(rollout.transcript) /\ Fault # "skip-transcript" THEN EFinish("missing-tool")
       ELSE IF variant = "changed-test" THEN EFinish("protected-test")
       ELSE IF rollout.receipt # ETree /\ Fault # "wrong-tree"
       THEN EFinish("receipt-tree")
       ELSE rollout' = [rollout EXCEPT !.phase = "published", !.branch = TRUE, !.checked = TRUE,
                !.tree = ETree, !.decisions = 1, !.pendingStarts = 1]
ERestart ==
    /\ rollout.phase = "published"
    /\ rollout' = [rollout EXCEPT !.phase = "restarted",
                 !.restored = IF variant \in {"drift","empty-history"} THEN <<>> ELSE rollout.transcript]
EReplayRequest ==
    /\ rollout.phase = "restarted"
    /\ IF rollout.restored # rollout.transcript THEN EFinish("drift")
       ELSE rollout' = [rollout EXCEPT !.phase = "replayed", !.replayed = TRUE,
                    !.decisions = IF Fault = "double-start" THEN @+1 ELSE @]
ERetest ==
    /\ rollout.phase = "replayed"
    /\ rollout' = [rollout EXCEPT !.phase = "retested",
              !.tested = IF variant = "wrong-retest" THEN EParent ELSE rollout.tree]
EVerdict ==
    /\ rollout.phase = "retested"
    /\ IF rollout.tested # rollout.tree THEN EFinish("wrong-retest")
       ELSE rollout' = [rollout EXCEPT !.hybridWitness = TRUE, !.phase = "done",
                  !.verdict = IF Fault = "inflate" THEN "live" ELSE "hybrid"]

ENext ==
    /\ UNCHANGED <<scenario,variant,jobs,commits,fleet>>
    /\ (EDoctor \/ EBuild \/ EListProvider \/ ESelect \/ ECheckSource \/ EInfer
        \/ EVerify \/ ERestart \/ EReplayRequest \/ ERetest \/ EVerdict
        \/ (rollout.phase = "done" /\ UNCHANGED rollout))
EProtocol == EInit /\ [][ENext]_v /\ WF_v(ENext)
ETypeOK ==
    /\ scenario = "runbook" /\ jobs = <<>> /\ commits = <<>> /\ fleet = 0
    /\ rollout.phase \in {"ready","doctor","built","listed","check-source","inferred","verify",
                          "published","restarted","replayed","retested","done"}
    /\ {rollout.listed,rollout.inference,rollout.liveWitness,rollout.hybridWitness,
        rollout.branch,rollout.checked,rollout.replayed} \subseteq BOOLEAN
    /\ rollout.toolMode \in {"none","model","script"} /\ rollout.provider \in {"unset","Qwen-live"}
    /\ rollout.decisions \in Nat /\ rollout.pendingStarts \in 0..1
ELiveWitnessComplete ==
    rollout.verdict = "live" =>
       (rollout.liveWitness /\ rollout.inference /\ rollout.provider = "Qwen-live"
        /\ rollout.toolMode = "model" /\ rollout.source = Revision)
EHybridIsExplicit ==
    rollout.hybridWitness =>
       (rollout.verdict = "hybrid" /\ rollout.inference /\ rollout.toolMode = "script" /\ ETranscriptComplete(rollout.transcript)
        /\ rollout.branch /\ rollout.replayed /\ rollout.tested = rollout.tree)
EPublicationExactTree ==
    rollout.branch => (ETranscriptComplete(rollout.transcript) /\ rollout.receipt = ETree /\ rollout.tree = ETree /\ rollout.checked
        /\ rollout.source = Revision /\ rollout.inference /\ rollout.toolMode = "script")
ERestartReplayStable == rollout.replayed =>
    (rollout.restored = rollout.transcript /\ ETranscriptComplete(rollout.transcript) /\ rollout.decisions = 1 /\ rollout.pendingStarts = 1)
EOutcome ==
    rollout.phase = "done" =>
       CASE variant = "listing" -> rollout.listed /\ ~rollout.inference /\ ~rollout.branch
         [] variant = "replay" -> ~rollout.inference /\ rollout.verdict = "replay" /\ ~rollout.branch
         [] variant = "archive" -> rollout.verdict = "historical" /\ rollout.source # Revision
         [] variant = "wrong-tree" -> rollout.verdict = "receipt-tree" /\ ~rollout.branch
         [] variant = "changed-test" -> rollout.verdict = "protected-test" /\ ~rollout.branch
         [] variant = "missing-tool" -> rollout.verdict = "missing-tool" /\ ~rollout.branch
         [] variant = "empty-history" -> rollout.verdict = "drift" /\ rollout.branch /\ ~rollout.hybridWitness
         [] variant = "empty-original" -> rollout.verdict = "missing-tool" /\ ~rollout.branch
         [] variant = "early-error" -> rollout.verdict = "setup-error" /\ ~rollout.branch
         [] variant = "live" -> rollout.verdict = "live" /\ ~rollout.branch
         [] variant = "hybrid" -> rollout.hybridWitness
         [] OTHER -> rollout.verdict = variant /\ ~rollout.hybridWitness
ERunbookProgress == <>(rollout.phase = "done")
=============================================================================
