# Agent API workflow corpus parity

Corpus: `crates/scarlett-flow/tests/agent_api_corpus` (94 executing tests) against the agent API reference implementation’s workflow test utilities at fa6d8949. A site is `supported` only when a test executes its body shape with literal expected values and replay.

Sites: 135 across 12 files (17+8+5+1+1+8+16+4+9+38+16+12), matching docs/workflow-corpus-agent-api.md; the earlier 147 counted 12 section headers.

Totals: defect 3, deliberately different 4, partial 19, supported 79, unsupported 30 (sum 135)

| site | title | class | note |
|---|---|---|---|
| basic-execution:441 | should execute a single step workflow successfully | supported |  |
| basic-execution:454 | should start workflow and complete successfully | supported |  |
| basic-execution:466 | should execute multiple runs of a workflow | supported |  |
| basic-execution:488 | should execute a single step workflow successfully with state | partial | state is a global kv merged by key; seeded through a set_state step, no initialState input |
| basic-execution:500 | should merge updateState calls that pass only the keys they change | partial | state is a global kv merged by key; seeded through a set_state step, no initialState input |
| basic-execution:508 | should keep updateState keys from each parallel branch | partial | state is a global kv merged by key; seeded through a set_state step, no initialState input |
| basic-execution:516 | should fail a step whose updateState breaks the state schema | unsupported | state schema validation: no state schema in scarlett/v1 |
| basic-execution:527 | should execute multiple steps in sequence | supported |  |
| basic-execution:544 | should execute multiple steps in parallel | supported |  |
| basic-execution:561 | should be able to bail workflow execution | partial | bail is expressed by routing to a finish node; no bail() primitive |
| basic-execution:584 | should have runId in the step execute function | unsupported | run id binding in expressions: expression scope is {input, nodes, kv, run.input} only |
| basic-execution:593 | should execute multiple steps in parallel with state | partial | state is a global kv merged by key; seeded through a set_state step, no initialState input |
| basic-execution:608 | should have access to typed workflow results | deliberately different | typed results are Rust types, not inferred TS types |
| basic-execution:616 | should pass input data through to steps | supported |  |
| basic-execution:624 | should throw error when execution flow not defined | deliberately different | a graph without entry/finish fails checked lowering with a source location |
| basic-execution:645 | should throw error when execution graph is not committed | deliberately different | there is no uncommitted graph; only checked graphs run |
| basic-execution:673 | should handle missing suspendData gracefully | unsupported | suspend/resume with suspendData: no suspend step in the pure engine |
| branching:615 | should run the if-then branch | supported |  |
| branching:628 | should run the else branch | supported |  |
| branching:641 | should handle three-way branching - low path | supported |  |
| branching:653 | should handle three-way branching - medium path | supported |  |
| branching:665 | should handle three-way branching - high path | supported |  |
| branching:677 | should pass correct data to selected branch - true path | supported |  |
| branching:690 | should execute nested else and if-branch | supported |  |
| branching:722 | should pass correct data to selected branch - false path | supported |  |
| simple-conditions:341 | should follow conditional chains | supported |  |
| simple-conditions:356 | should follow conditional chains with state | supported |  |
| simple-conditions:371 | should handle failing dependencies | supported |  |
| simple-conditions:396 | should support simple string conditions | supported |  |
| simple-conditions:420 | should support custom condition functions | supported |  |
| complex-conditions:111 | should handle nested AND/OR conditions | supported |  |
| multiple-chains:99 | should run multiple chains in parallel | supported |  |
| loops:487 | should run an until loop | supported |  |
| loops:502 | should run a nested until loop | supported |  |
| loops:517 | should run a while loop | supported |  |
| loops:532 | should run a nested while loop | supported |  |
| loops:547 | should exit loop immediately when condition is already met | supported |  |
| loops:563 | should accumulate data across loop iterations | supported |  |
| loops:578 | should fail the run when the loop condition throws | supported |  |
| loops:595 | should stream the failed loop step when the loop condition throws | unsupported | stream events for failed loop step: no streaming progress events |
| foreach:734 | should run a single item concurrency (default) for loop | supported |  |
| foreach:766 | should run a concurrent for loop | supported | proved by max_inflight, not timing |
| foreach:789 | should run a partial concurrency for loop | supported | proved by max_inflight, not timing |
| foreach:810 | should handle empty array in foreach | defect | empty parallel for_each does not publish empty output (EngineRegions) |
| foreach:827 | should chain steps before foreach and aggregate results after | supported |  |
| foreach:851 | should update state after each concurrent batch in foreach step | partial | state written by iterations merges by key |
| foreach:865 | should bail foreach execution when called in a concurrent batch | unsupported | bail() inside a concurrent batch |
| foreach:879 | should aggregate results correctly from foreach iterations | supported |  |
| foreach:908 | should emit per-iteration progress events during foreach streaming | unsupported | streaming progress events for foreach |
| foreach:970 | should emit per-iteration progress events with concurrency during foreach streaming | unsupported | streaming progress events for foreach |
| foreach:1001 | should emit progress event with failed iterationStatus when a foreach iteration fails | unsupported | streaming progress events for foreach |
| foreach:1086 | fails the run with the error of the failing iteration | supported |  |
| foreach:1101 | keeps the first failure when another iteration fails after it | supported |  |
| foreach:1129 | fails a time-travel replay when a previously failed iteration fails again | unsupported | time travel |
| foreach:1170 | should fail the run when the concurrency function throws | unsupported | concurrency as a dynamic function; max_parallel is a literal bound |
| foreach:1186 | should stream a failed run when the concurrency function throws | unsupported | streaming progress events for foreach |
| retry:213 | should retry a step default 0 times | supported |  |
| retry:230 | should retry a step with a custom retry config | supported |  |
| retry:247 | should retry a step with step retries option, overriding the workflow retry config | supported |  |
| retry:264 | should finish a resumed step whose first resumed attempt fails, using the same resume data | unsupported | retry after resume: no suspend/resume |
| nested-workflows:456 | continues the parent after resuming a nested child directly | unsupported | directNestedChildResume: no resume |
| nested-workflows:482 | should execute nested workflow as a step | supported |  |
| nested-workflows:501 | should handle failing steps in nested workflows | supported |  |
| nested-workflows:516 | should pass data between parent and nested workflow | supported |  |
| nested-workflows:531 | should execute nested workflow with conditions | supported |  |
| nested-workflows:545 | should handle multiple levels of nesting | supported |  |
| nested-workflows:561 | should execute nested workflow with state | partial | a child workflow runs with its own kv; state is shared only by explicit input/output passing |
| nested-workflows:573 | should execute nested workflow with state being set by the nested workflow | partial | a child workflow runs with its own kv; state is shared only by explicit input/output passing |
| nested-workflows:588 | should keep state set by a nested workflow that runs as a loop body | partial | a child workflow runs with its own kv; state is shared only by explicit input/output passing |
| variable-resolution:1149 | should resolve trigger data | supported |  |
| variable-resolution:1200 | should provide access to step results via getStepResult helper | supported |  |
| variable-resolution:1282 | resolves to the same values as getStepResult in a step execute | partial | getStepResult helper is nodes.X.output; no sync/async helper split; state read via kv |
| variable-resolution:1306 | is available in branch conditions | supported |  |
| variable-resolution:1316 | sees the latest iteration in dowhile and dountil conditions | supported |  |
| variable-resolution:1326 | is available in sleep and sleepUntil fns | unsupported | sleep/sleepUntil functions: no sleep step |
| variable-resolution:1336 | is available in a .map(fn) mapping | supported |  |
| variable-resolution:1347 | resolves to the state or only the named keys, with the step's own setState changes | partial | getStepResult helper is nodes.X.output; no sync/async helper split; state read via kv |
| variable-resolution:1368 | is available in loop predicates, sleep fns, .map fns and branch conditions | partial | getStepResult helper is nodes.X.output; no sync/async helper split; state read via kv |
| variable-resolution:1387 | matches the sync state field | partial | getStepResult helper is nodes.X.output; no sync/async helper split; state read via kv |
| variable-resolution:1400 | should resolve trigger data from context | supported |  |
| variable-resolution:1442 | should resolve trigger data from getInitData | supported |  |
| variable-resolution:1505 | should resolve variables from previous steps via .map() | supported |  |
| variable-resolution:1568 | should resolve inputs from previous steps that are not objects | supported |  |
| variable-resolution:1621 | should resolve inputs from previous steps that are arrays | supported |  |
| variable-resolution:1674 | should resolve constant values via .map() | supported |  |
| variable-resolution:1739 | should resolve fully dynamic input via .map() | supported |  |
| variable-resolution:1800 | should resolve trigger data and DI requestContext values via .map() | unsupported | requestContext binding |
| variable-resolution:1824 | should resolve dynamic mappings via .map() | supported |  |
| variable-resolution:1851 | should resolve dynamic mappings via .map() with custom step id | supported |  |
| variable-resolution:1890 | interpolates ${inputData.<path>} | supported | template interpolation |
| variable-resolution:1902 | interpolates ${initData.<path>}, ${inputData.<path>}, ${state.<path>}, ${requestContext.<key>} | unsupported | requestContext binding |
| variable-resolution:1915 | interpolates ${stepResults.<stepId>.<path>} for a non-adjacent step | supported | template interpolation |
| variable-resolution:1927 | renders null/undefined placeholder values as empty string | supported | template interpolation |
| variable-resolution:1943 | JSON-stringifies a placeholder value that resolves to an object/array | supported | template interpolation |
| variable-resolution:1955 | throws when stepResults references a non-existent step | defect | expression referencing an unknown node yields null instead of a typed error (YamlErrors) |
| variable-resolution:1969 | resolves an empty template to an empty string | supported | template interpolation |
| variable-resolution:1978 | passes through templates with no placeholders verbatim | supported | template interpolation |
| variable-resolution:1986 | handles adjacent placeholders, placeholder-at-start, and placeholder-at-end | supported | template interpolation |
| variable-resolution:2001 | leaves a stray `$` in the literal portion alone | supported | template interpolation |
| variable-resolution:2009 | supports numeric path segments (array indexing via JS coercion) | supported | template interpolation |
| variable-resolution:2017 | preserves newlines in multiline templates | supported | template interpolation |
| variable-resolution:2028 | resolves templates longer than the 1000-char serialization cap | supported | template interpolation |
| variable-resolution:2043 | throws at workflow-definition time when a placeholder has whitespace inside | partial | placeholder syntax is ${{ expr }}; malformed expressions fail at lowering with a location, the agent API placeholder namespaces do not exist |
| variable-resolution:2061 | throws at workflow-definition time when a placeholder is empty | partial | placeholder syntax is ${{ expr }}; malformed expressions fail at lowering with a location, the agent API placeholder namespaces do not exist |
| variable-resolution:2079 | throws at workflow-definition time on an unknown namespace | partial | placeholder syntax is ${{ expr }}; malformed expressions fail at lowering with a location, the agent API placeholder namespaces do not exist |
| variable-resolution:2097 | accepts a bare ${stepResults.<stepId>} placeholder at workflow-definition time (scalar path) | partial | placeholder syntax is ${{ expr }}; malformed expressions fail at lowering with a location, the agent API placeholder namespaces do not exist |
| variable-resolution:2115 | throws at workflow-definition time when stepResults placeholder has no step id | partial | placeholder syntax is ${{ expr }}; malformed expressions fail at lowering with a location, the agent API placeholder namespaces do not exist |
| schema-validation:438 | should throw error if trigger data is invalid | unsupported | zod-style input/output schema validation errors; per-run inputs validated by TypedInputs YAML inputs |
| schema-validation:454 | should use default value from inputSchema | supported |  |
| schema-validation:469 | should throw error if inputData is invalid | unsupported | zod-style input/output schema validation errors; per-run inputs validated by TypedInputs YAML inputs |
| schema-validation:484 | should use default value from inputSchema for step input | supported |  |
| schema-validation:495 | should allow a steps input schema to be a subset of the previous step output schema | supported |  |
| schema-validation:507 | should properly validate input schema when .map is used after .foreach - bug #11313 | supported |  |
| schema-validation:530 | should throw error if inputData is invalid in workflow with .map() | unsupported | zod-style input/output schema validation errors; per-run inputs validated by TypedInputs YAML inputs |
| schema-validation:544 | should throw error if inputData is invalid in nested workflows | unsupported | zod-style input/output schema validation errors; per-run inputs validated by TypedInputs YAML inputs |
| schema-validation:557 | should preserve ZodError as cause when input validation fails | unsupported | zod-style input/output schema validation errors; per-run inputs validated by TypedInputs YAML inputs |
| schema-validation:574 | should throw error if waitForEvent is used | unsupported | waitForEvent |
| schema-validation:609 | applies a top-level object default when inputData is omitted | supported |  |
| schema-validation:634 | uses an explicit value over the inputSchema default | supported |  |
| schema-validation:645 | applies a scalar inputSchema default when inputData is omitted | supported | scalar default via default() |
| schema-validation:656 | accepts explicit null for a nullable inputSchema | supported |  |
| schema-validation:667 | passes omitted inputData to the first step as undefined when validateInputs is off | partial | omitted input is null |
| schema-validation:679 | still rejects omitted inputData when the inputSchema has no default | unsupported | zod-style input/output schema validation errors; per-run inputs validated by TypedInputs YAML inputs |
| error-handling:508 | should handle step execution errors | supported |  |
| error-handling:531 | should handle variable resolution errors | defect | bad expression reference gives null not error (YamlErrors) |
| error-handling:554 | should handle step execution errors within parallel branches | supported |  |
| error-handling:577 | should preserve custom error properties when step throws error with extra fields | unsupported | error identity / cause chain / custom error props: errors are typed Rust values with messages |
| error-handling:599 | should propagate step error to workflow-level error | unsupported | error identity / cause chain / custom error props: errors are typed Rust values with messages |
| error-handling:613 | should handle step execution errors within nested workflows | supported |  |
| error-handling:633 | should preserve error.cause chain in result.error | unsupported | error identity / cause chain / custom error props: errors are typed Rust values with messages |
| error-handling:659 | should load serialized error from storage via getWorkflowRunById | unsupported | error storage roundtrip / logger integration of the reference implementation |
| error-handling:703 | should persist error message without stack trace in snapshot | unsupported | error storage roundtrip / logger integration of the reference implementation |
| error-handling:749 | should persist AgentApiError message without stack trace in snapshot | unsupported | error storage roundtrip / logger integration of the reference implementation |
| error-handling:797 | should log step execution errors via the agent API logger | unsupported | error storage roundtrip / logger integration of the reference implementation |
| error-handling:851 | should return empty result when the agent API is not initialized | deliberately different | no agent API instance; engine is constructed with its host |
