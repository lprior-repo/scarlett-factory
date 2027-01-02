# Agent API workflow test corpus

Inventory of every `it` in the agent API workflow test utilities, one row per source case site.

- Upstream: `example-org/agents`, revision `fa6d89490e8eb6451d329397271e4d48269b37a0`
- Path: `workflows/_test-utils/src/domains/` (all `*.ts` files; no other agent API directory)
- Total case sites: **625** in **73** files with rows. Zero `test(` calls.
- Breakdown: `it(` 408, `it.each` 3, `it.skip` 1, `it.skipIf(...)` 213. Each `it.skipIf` is one site. Each `it.each` or table-driven site is one row, even where it expands to several runs.
- Search commands: `grep -rE '^\s*it[.(]' workflows/_test-utils/src/domains | wc -l` gives 625. Per form: `grep -rE '^\s*it\(' … | wc -l` gives 408, `grep -rE '^\s*it\.each' … | wc -l` gives 3, `grep -rE '^\s*it\.skip\(' … | wc -l` gives 1, `grep -rE '^\s*it\.skipIf' … | wc -l` gives 213.
- Earlier draft: the count of 108 is incorrect. The correct figure is 625.
- Titles were not checked against test bodies. Test names are the upstream `it` titles, verbatim.
- Class and Covering test are left as `pending`.

## Area rule

Area is decided per domain file from its code, not from its title. Comment lines are skipped. A file is `workflow` if any of its non-comment lines calls `createWorkflow(` or `createStep(`. Otherwise it is `agent` if any line calls `new Agent(`, `createDurableAgent(` or `createAgent(`. Every file with rows has at least one of these markers.

| Area | Files | Rows |
|---|---|---|
| workflow | 27 | 352 |
| agent | 46 | 273 |
| **total** | **73** | **625** |

Check: 352 + 273 = 625 = 625.

## Files and area

| File | Area | Rows | Non-comment workflow calls | Non-comment agent calls |
|---|---|---|---|---|
| `abort.ts` | workflow | 7 | 22 | 0 |
| `advanced-durable-only.ts` | agent | 6 | 0 | 12 |
| `advanced.ts` | agent | 24 | 0 | 24 |
| `agent-id-context.ts` | agent | 1 | 0 | 1 |
| `agent-step.ts` | workflow | 13 | 44 | 5 |
| `background-tasks.ts` | agent | 4 | 0 | 6 |
| `basic-execution.ts` | workflow | 17 | 31 | 0 |
| `branching.ts` | workflow | 8 | 33 | 0 |
| `callbacks.ts` | workflow | 29 | 49 | 5 |
| `clone.ts` | workflow | 2 | 14 | 0 |
| `complex-conditions.ts` | workflow | 1 | 4 | 0 |
| `constructor.ts` | agent | 2 | 0 | 2 |
| `dependency-injection.ts` | workflow | 6 | 19 | 0 |
| `dynamic-memory.ts` | agent | 5 | 0 | 5 |
| `error-handling.ts` | workflow | 12 | 26 | 0 |
| `fga.ts` | agent | 6 | 0 | 6 |
| `foreach.ts` | workflow | 16 | 40 | 0 |
| `images.ts` | agent | 12 | 0 | 12 |
| `input-processors.ts` | agent | 3 | 0 | 6 |
| `interoperability.ts` | workflow | 6 | 11 | 1 |
| `loops.ts` | workflow | 8 | 20 | 0 |
| `memory-metadata.ts` | agent | 3 | 0 | 3 |
| `memory-persistence.ts` | agent | 3 | 0 | 6 |
| `memory-readonly.ts` | agent | 4 | 0 | 4 |
| `memory-requestcontext-inheritance.ts` | agent | 2 | 0 | 3 |
| `memory.ts` | agent | 3 | 0 | 3 |
| `model-fallback-runtime.ts` | agent | 5 | 0 | 5 |
| `model-fallback.ts` | agent | 6 | 0 | 6 |
| `multiple-chains.ts` | workflow | 1 | 8 | 0 |
| `nested-workflows.ts` | workflow | 9 | 39 | 0 |
| `network.ts` | agent | 8 | 0 | 14 |
| `observe.ts` | agent | 6 | 0 | 6 |
| `per-step.ts` | workflow | 11 | 36 | 0 |
| `prepare.ts` | agent | 7 | 0 | 7 |
| `processor-pipeline.ts` | agent | 5 | 0 | 10 |
| `pubsub.ts` | agent | 7 | 0 | 4 |
| `reasoning-memory.ts` | agent | 3 | 0 | 3 |
| `reasoning.ts` | agent | 11 | 0 | 11 |
| `recovery.ts` | agent | 3 | 0 | 6 |
| `request-context-schema.ts` | agent | 4 | 0 | 4 |
| `request-context.ts` | agent | 10 | 0 | 10 |
| `restart.ts` | workflow | 7 | 24 | 0 |
| `retry.ts` | workflow | 4 | 11 | 0 |
| `run-count.ts` | workflow | 3 | 8 | 0 |
| `save-and-errors.ts` | agent | 3 | 0 | 3 |
| `schema-validation.ts` | workflow | 16 | 29 | 0 |
| `scorers.ts` | agent | 4 | 0 | 8 |
| `simple-conditions.ts` | workflow | 5 | 20 | 0 |
| `skills-with-custom-processors.ts` | agent | 2 | 0 | 4 |
| `stopwhen.ts` | agent | 9 | 0 | 9 |
| `storage.ts` | workflow | 9 | 26 | 0 |
| `stream-id.ts` | agent | 3 | 0 | 4 |
| `stream-until-idle.ts` | agent | 3 | 0 | 3 |
| `stream.ts` | agent | 5 | 0 | 5 |
| `streaming.ts` | workflow | 24 | 63 | 16 |
| `structured-output.ts` | agent | 10 | 0 | 10 |
| `suspend-resume.ts` | workflow | 53 | 183 | 0 |
| `time-travel.ts` | workflow | 40 | 99 | 0 |
| `title-generation.ts` | agent | 3 | 0 | 3 |
| `tool-approval.ts` | agent | 10 | 0 | 10 |
| `tool-concurrency.ts` | agent | 10 | 0 | 10 |
| `tool-suspension.ts` | agent | 11 | 0 | 11 |
| `tool-workflow-execution.ts` | agent | 8 | 0 | 8 |
| `tools.ts` | agent | 4 | 0 | 4 |
| `tracing.ts` | workflow | 3 | 6 | 0 |
| `uimessage.ts` | agent | 12 | 0 | 12 |
| `usage.ts` | agent | 12 | 0 | 12 |
| `v3-features.ts` | agent | 2 | 0 | 2 |
| `variable-resolution.ts` | workflow | 38 | 120 | 0 |
| `version-overrides.ts` | agent | 2 | 0 | 4 |
| `workflow-runs.ts` | workflow | 4 | 10 | 0 |
| `working-memory-context.ts` | agent | 3 | 0 | 3 |
| `workspace.ts` | agent | 4 | 0 | 8 |

## Rows

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `abort.ts:336` | should provide abort signal to step execute function | workflow | pending | pending |
| `abort.ts:346` | should provide abort function to step execute function | workflow | pending | pending |
| `abort.ts:357` | should abort workflow when abort function is called | workflow | pending | pending |
| `abort.ts:371` | should prepare workflow for immediate abort | workflow | pending | pending |
| `abort.ts:385` | should provide abort signal that can be listened to during step execution | workflow | pending | pending |
| `abort.ts:407` | should have nested workflow setup for abort propagation testing | workflow | pending | pending |
| `abort.ts:426` | should suspend workflow that can be canceled | workflow | pending | pending |
| `advanced-durable-only.ts:24` | should store model in registry for runtime access | agent | pending | pending |
| `advanced-durable-only.ts:44` | should handle multiple concurrent prepare calls | agent | pending | pending |
| `advanced-durable-only.ts:68` | should isolate registry entries between runs | agent | pending | pending |
| `advanced-durable-only.ts:105` | should provide access to wrapped agent | agent | pending | pending |
| `advanced-durable-only.ts:123` | should handle multiple concurrent prepare calls | agent | pending | pending |
| `advanced-durable-only.ts:143` | should handle MessageList serialization and deserialization | agent | pending | pending |
| `advanced.ts:24` | should include agent instructions in workflow input | agent | pending | pending |
| `advanced.ts:40` | should handle array instructions | agent | pending | pending |
| `advanced.ts:54` | should handle empty instructions | agent | pending | pending |
| `advanced.ts:68` | should handle instructions override in stream options | agent | pending | pending |
| `advanced.ts:87` | should include context messages in workflow input | agent | pending | pending |
| `advanced.ts:104` | should handle string context | agent | pending | pending |
| `advanced.ts:123` | should handle string message input | agent | pending | pending |
| `advanced.ts:139` | should handle array of strings | agent | pending | pending |
| `advanced.ts:154` | should handle message objects with role and content | agent | pending | pending |
| `advanced.ts:173` | should handle array message format | agent | pending | pending |
| `advanced.ts:188` | should handle empty content messages | agent | pending | pending |
| `advanced.ts:203` | should handle multi-part content messages | agent | pending | pending |
| `advanced.ts:226` | should create fully JSON-serializable workflow input | agent | pending | pending |
| `advanced.ts:267` | should serialize model configuration correctly | agent | pending | pending |
| `advanced.ts:288` | should serialize state with memory info correctly | agent | pending | pending |
| `advanced.ts:312` | should serialize options correctly | agent | pending | pending |
| `advanced.ts:340` | should handle complex tool metadata serialization | agent | pending | pending |
| `advanced.ts:381` | should extract model provider and modelId | agent | pending | pending |
| `advanced.ts:399` | should use explicit name when provided | agent | pending | pending |
| `advanced.ts:418` | should use ID as name when name not provided | agent | pending | pending |
| `advanced.ts:432` | should handle special characters in ID | agent | pending | pending |
| `advanced.ts:450` | should generate unique runIds for each prepare call | agent | pending | pending |
| `advanced.ts:474` | should generate unique messageIds for each prepare call | agent | pending | pending |
| `advanced.ts:496` | should allow custom runId via options | agent | pending | pending |
| `agent-id-context.ts:28` | should populate context.agent.agentId with the agent id when agent calls a tool | agent | pending | pending |
| `agent-step.ts:453` | should execute workflow with step that simulates agent behavior | workflow | pending | pending |
| `agent-step.ts:465` | should chain steps before and after agent-like step | workflow | pending | pending |
| `agent-step.ts:485` | should handle agent step errors gracefully | workflow | pending | pending |
| `agent-step.ts:501` | should execute agent-like steps in parallel | workflow | pending | pending |
| `agent-step.ts:526` | should execute agent-like nested workflow as a step | workflow | pending | pending |
| `agent-step.ts:546` | should handle agent-like step in deeply nested workflow | workflow | pending | pending |
| `agent-step.ts:567` | should pass options through to agent-like step | workflow | pending | pending |
| `agent-step.ts:590` | should be able to use an agent as a step via an agent API instance | workflow | pending | pending |
| `agent-step.ts:738` | should be able to use an agent as a step in nested workflow via an agent API instance | workflow | pending | pending |
| `agent-step.ts:884` | should execute an agent via the .agent() builder | workflow | pending | pending |
| `agent-step.ts:897` | should run the same agent twice under distinct step ids | workflow | pending | pending |
| `agent-step.ts:913` | should execute an agent via .then(createStep(agent)) | workflow | pending | pending |
| `agent-step.ts:925` | should resolve a string-id agent from the agent API registry at execution | workflow | pending | pending |
| `background-tasks.ts:20` | should serialize skipBgTaskWait flag in workflow input options | agent | pending | pending |
| `background-tasks.ts:40` | should not set skipBgTaskWait when not provided | agent | pending | pending |
| `background-tasks.ts:58` | should stash backgroundTaskManager in registry entry when the agent API has bg tasks enabled | agent | pending | pending |
| `background-tasks.ts:87` | should include backgroundTaskPending in iteration state schema | agent | pending | pending |
| `basic-execution.ts:441` | should execute a single step workflow successfully | workflow | pending | pending |
| `basic-execution.ts:454` | should start workflow and complete successfully | workflow | pending | pending |
| `basic-execution.ts:466` | should execute multiple runs of a workflow | workflow | pending | pending |
| `basic-execution.ts:488` | should execute a single step workflow successfully with state | workflow | pending | pending |
| `basic-execution.ts:500` | should merge updateState calls that pass only the keys they change | workflow | pending | pending |
| `basic-execution.ts:508` | should keep updateState keys from each parallel branch | workflow | pending | pending |
| `basic-execution.ts:516` | should fail a step whose updateState breaks the state schema | workflow | pending | pending |
| `basic-execution.ts:527` | should execute multiple steps in sequence | workflow | pending | pending |
| `basic-execution.ts:544` | should execute multiple steps in parallel | workflow | pending | pending |
| `basic-execution.ts:561` | should be able to bail workflow execution | workflow | pending | pending |
| `basic-execution.ts:584` | should have runId in the step execute function | workflow | pending | pending |
| `basic-execution.ts:593` | should execute multiple steps in parallel with state | workflow | pending | pending |
| `basic-execution.ts:608` | should have access to typed workflow results | workflow | pending | pending |
| `basic-execution.ts:616` | should pass input data through to steps | workflow | pending | pending |
| `basic-execution.ts:624` | should throw error when execution flow not defined | workflow | pending | pending |
| `basic-execution.ts:645` | should throw error when execution graph is not committed | workflow | pending | pending |
| `basic-execution.ts:673` | should handle missing suspendData gracefully | workflow | pending | pending |
| `branching.ts:615` | should run the if-then branch | workflow | pending | pending |
| `branching.ts:628` | should run the else branch | workflow | pending | pending |
| `branching.ts:641` | should handle three-way branching - low path | workflow | pending | pending |
| `branching.ts:653` | should handle three-way branching - medium path | workflow | pending | pending |
| `branching.ts:665` | should handle three-way branching - high path | workflow | pending | pending |
| `branching.ts:677` | should pass correct data to selected branch - true path | workflow | pending | pending |
| `branching.ts:690` | should execute nested else and if-branch | workflow | pending | pending |
| `branching.ts:722` | should pass correct data to selected branch - false path | workflow | pending | pending |
| `callbacks.ts:16` | should invoke onFinish callback when streaming completes | workflow | pending | pending |
| `callbacks.ts:34` | should invoke onError callback when error occurs | workflow | pending | pending |
| `callbacks.ts:52` | should invoke onStepFinish callback after each step | workflow | pending | pending |
| `callbacks.ts:77` | should handle model throwing error during streaming | workflow | pending | pending |
| `callbacks.ts:99` | should allow cleanup after error | workflow | pending | pending |
| `callbacks.ts:1118` | should call onFinish callback when workflow succeeds | workflow | pending | pending |
| `callbacks.ts:1127` | should call onError callback when workflow fails | workflow | pending | pending |
| `callbacks.ts:1136` | should pass workflow result to onFinish callback | workflow | pending | pending |
| `callbacks.ts:1146` | should not call onError callback when workflow succeeds | workflow | pending | pending |
| `callbacks.ts:1158` | should call both onFinish and onError when workflow fails | workflow | pending | pending |
| `callbacks.ts:1171` | should support async onFinish callback | workflow | pending | pending |
| `callbacks.ts:1180` | should support async onError callback | workflow | pending | pending |
| `callbacks.ts:1189` | should provide runId in onFinish callback | workflow | pending | pending |
| `callbacks.ts:1200` | should provide workflowId in onFinish callback | workflow | pending | pending |
| `callbacks.ts:1210` | should provide state in onFinish callback | workflow | pending | pending |
| `callbacks.ts:1221` | should provide resourceId in onFinish callback when provided | workflow | pending | pending |
| `callbacks.ts:1235` | should provide runId in onError callback | workflow | pending | pending |
| `callbacks.ts:1246` | should provide workflowId in onError callback | workflow | pending | pending |
| `callbacks.ts:1256` | should call onFinish with suspended status when workflow suspends | workflow | pending | pending |
| `callbacks.ts:1269` | should provide getInitData function in onFinish callback | workflow | pending | pending |
| `callbacks.ts:1279` | should provide getInitData function in onError callback | workflow | pending | pending |
| `callbacks.ts:1289` | should provide logger in onFinish callback | workflow | pending | pending |
| `callbacks.ts:1301` | should provide logger in onError callback | workflow | pending | pending |
| `callbacks.ts:1313` | should provide requestContext in onFinish callback | workflow | pending | pending |
| `callbacks.ts:1326` | should provide requestContext in onError callback | workflow | pending | pending |
| `callbacks.ts:1339` | should provide an agent API instance in onFinish callback | workflow | pending | pending |
| `callbacks.ts:1350` | should provide an agent API instance in onError callback | workflow | pending | pending |
| `callbacks.ts:1360` | should provide resourceId in onError callback when provided | workflow | pending | pending |
| `callbacks.ts:1373` | should provide state in onError callback | workflow | pending | pending |
| `clone.ts:239` | should be able to clone workflows as steps | workflow | pending | pending |
| `clone.ts:276` | should be able to spec out workflow result via variables | workflow | pending | pending |
| `complex-conditions.ts:111` | should handle nested AND/OR conditions | workflow | pending | pending |
| `constructor.ts:16` | should create agent with id and name | agent | pending | pending |
| `constructor.ts:31` | should use agent id as name when name is not provided | agent | pending | pending |
| `dependency-injection.ts:325` | should provide requestContext to step execute function | workflow | pending | pending |
| `dependency-injection.ts:336` | should propagate requestContext values through workflow steps | workflow | pending | pending |
| `dependency-injection.ts:352` | should not show removed requestContext values in subsequent steps | workflow | pending | pending |
| `dependency-injection.ts:370` | should work with custom requestContext - bug #4442 | workflow | pending | pending |
| `dependency-injection.ts:389` | should inject requestContext into steps during resume | workflow | pending | pending |
| `dependency-injection.ts:409` | should preserve requestContext values set before suspension through resume | workflow | pending | pending |
| `dynamic-memory.ts:16` | should propagate memory config via prepare | agent | pending | pending |
| `dynamic-memory.ts:39` | should handle thread as object with id | agent | pending | pending |
| `dynamic-memory.ts:59` | should handle string thread format | agent | pending | pending |
| `dynamic-memory.ts:77` | should return threadId and resourceId from stream | agent | pending | pending |
| `dynamic-memory.ts:99` | should serialize readOnly flag in memory config | agent | pending | pending |
| `error-handling.ts:508` | should handle step execution errors | workflow | pending | pending |
| `error-handling.ts:531` | should handle variable resolution errors | workflow | pending | pending |
| `error-handling.ts:554` | should handle step execution errors within parallel branches | workflow | pending | pending |
| `error-handling.ts:577` | should preserve custom error properties when step throws error with extra fields | workflow | pending | pending |
| `error-handling.ts:599` | should propagate step error to workflow-level error | workflow | pending | pending |
| `error-handling.ts:613` | should handle step execution errors within nested workflows | workflow | pending | pending |
| `error-handling.ts:633` | should preserve error.cause chain in result.error | workflow | pending | pending |
| `error-handling.ts:659` | should load serialized error from storage via getWorkflowRunById | workflow | pending | pending |
| `error-handling.ts:703` | should persist error message without stack trace in snapshot | workflow | pending | pending |
| `error-handling.ts:749` | should persist AgentApiError message without stack trace in snapshot | workflow | pending | pending |
| `error-handling.ts:797` | should log step execution errors via the agent API logger | workflow | pending | pending |
| `error-handling.ts:851` | should return empty result when the agent API is not initialized | workflow | pending | pending |
| `fga.ts:57` | forwards the stream() actor into the tool execution context | agent | pending | pending |
| `fga.ts:91` | tools see no actor when stream() is called without one | agent | pending | pending |
| `fga.ts:124` | a resumed segment executes with the resume-call actor, not the initial one | agent | pending | pending |
| `fga.ts:193` | stream() rejects before the model runs when agents:execute is denied | agent | pending | pending |
| `fga.ts:213` | fails closed when FGA is configured and no identity is available | agent | pending | pending |
| `fga.ts:230` | a trusted system actor bypasses user-membership resolution | agent | pending | pending |
| `foreach.ts:734` | should run a single item concurrency (default) for loop | workflow | pending | pending |
| `foreach.ts:766` | should run a concurrent for loop | workflow | pending | pending |
| `foreach.ts:789` | should run a partial concurrency for loop | workflow | pending | pending |
| `foreach.ts:810` | should handle empty array in foreach | workflow | pending | pending |
| `foreach.ts:827` | should chain steps before foreach and aggregate results after | workflow | pending | pending |
| `foreach.ts:851` | should update state after each concurrent batch in foreach step | workflow | pending | pending |
| `foreach.ts:865` | should bail foreach execution when called in a concurrent batch | workflow | pending | pending |
| `foreach.ts:879` | should aggregate results correctly from foreach iterations | workflow | pending | pending |
| `foreach.ts:908` | should emit per-iteration progress events during foreach streaming | workflow | pending | pending |
| `foreach.ts:970` | should emit per-iteration progress events with concurrency during foreach streaming | workflow | pending | pending |
| `foreach.ts:1001` | should emit progress event with failed iterationStatus when a foreach iteration fails | workflow | pending | pending |
| `foreach.ts:1086` | fails the run with the error of the failing iteration | workflow | pending | pending |
| `foreach.ts:1101` | keeps the first failure when another iteration fails after it | workflow | pending | pending |
| `foreach.ts:1129` | fails a time-travel replay when a previously failed iteration fails again | workflow | pending | pending |
| `foreach.ts:1170` | should fail the run when the concurrency function throws | workflow | pending | pending |
| `foreach.ts:1186` | should stream a failed run when the concurrency function throws | workflow | pending | pending |
| `images.ts:20` | should accept raw base64 image in message content | agent | pending | pending |
| `images.ts:44` | should handle data URI format images | agent | pending | pending |
| `images.ts:69` | should accept HTTP URL images in message content | agent | pending | pending |
| `images.ts:92` | should handle HTTPS URL images | agent | pending | pending |
| `images.ts:117` | should handle multiple images in different formats | agent | pending | pending |
| `images.ts:142` | should handle text and image interleaved | agent | pending | pending |
| `images.ts:170` | should serialize image content in workflow input | agent | pending | pending |
| `images.ts:197` | should handle large base64 images | agent | pending | pending |
| `images.ts:226` | should handle images with memory configuration | agent | pending | pending |
| `images.ts:261` | should handle empty image content gracefully | agent | pending | pending |
| `images.ts:284` | should handle message with only image (no text) | agent | pending | pending |
| `images.ts:304` | should handle special characters in image URLs | agent | pending | pending |
| `input-processors.ts:18` | should prepare without error when inputProcessors configured | agent | pending | pending |
| `input-processors.ts:45` | should stream with input processors | agent | pending | pending |
| `input-processors.ts:73` | should handle empty processors array | agent | pending | pending |
| `interoperability.ts:144` | should be able to use all action types in a workflow | workflow | pending | pending |
| `interoperability.ts:167` | should execute a tool via the .tool() builder | workflow | pending | pending |
| `interoperability.ts:180` | should chain .map() before .tool() | workflow | pending | pending |
| `interoperability.ts:192` | should execute a tool via .then(createStep(tool)) | workflow | pending | pending |
| `interoperability.ts:204` | should run tool and agent steps in parallel | workflow | pending | pending |
| `interoperability.ts:220` | should resolve a string-id tool from the agent API registry at execution | workflow | pending | pending |
| `loops.ts:487` | should run an until loop | workflow | pending | pending |
| `loops.ts:502` | should run a nested until loop | workflow | pending | pending |
| `loops.ts:517` | should run a while loop | workflow | pending | pending |
| `loops.ts:532` | should run a nested while loop | workflow | pending | pending |
| `loops.ts:547` | should exit loop immediately when condition is already met | workflow | pending | pending |
| `loops.ts:563` | should accumulate data across loop iterations | workflow | pending | pending |
| `loops.ts:578` | should fail the run when the loop condition throws | workflow | pending | pending |
| `loops.ts:595` | should stream the failed loop step when the loop condition throws | workflow | pending | pending |
| `memory-metadata.ts:16` | should handle thread with metadata in prepare | agent | pending | pending |
| `memory-metadata.ts:36` | should extract threadId from object format | agent | pending | pending |
| `memory-metadata.ts:55` | should return correct threadId from stream with metadata | agent | pending | pending |
| `memory-persistence.ts:18` | should serialize savePerStep flag in workflow input state | agent | pending | pending |
| `memory-persistence.ts:38` | should serialize observationalMemory flag in workflow input state | agent | pending | pending |
| `memory-persistence.ts:62` | should default persistence flags to undefined when not set | agent | pending | pending |
| `memory-readonly.ts:16` | should serialize readOnly: true in workflow input | agent | pending | pending |
| `memory-readonly.ts:37` | should serialize readOnly: false in workflow input | agent | pending | pending |
| `memory-readonly.ts:58` | should handle absent readOnly option | agent | pending | pending |
| `memory-readonly.ts:78` | should complete stream with readOnly option | agent | pending | pending |
| `memory-requestcontext-inheritance.ts:16` | should produce independent workflowInputs for different memory configs | agent | pending | pending |
| `memory-requestcontext-inheritance.ts:48` | should serialize different readOnly values for sequential agents | agent | pending | pending |
| `memory.ts:11` | should track threadId and resourceId in stream result | agent | pending | pending |
| `memory.ts:34` | should handle streaming without memory options | agent | pending | pending |
| `memory.ts:52` | should handle thread object with id | agent | pending | pending |
| `model-fallback-runtime.ts:17` | should fall back to second model when primary fails | agent | pending | pending |
| `model-fallback-runtime.ts:46` | should retry model before falling back | agent | pending | pending |
| `model-fallback-runtime.ts:77` | should skip disabled models in execution | agent | pending | pending |
| `model-fallback-runtime.ts:115` | should fall back after exhausting retries on first model | agent | pending | pending |
| `model-fallback-runtime.ts:148` | should invoke onError when all models are exhausted | agent | pending | pending |
| `model-fallback.ts:17` | should accept model list configuration | agent | pending | pending |
| `model-fallback.ts:35` | should serialize model list config in workflow input | agent | pending | pending |
| `model-fallback.ts:61` | should filter disabled models from workflow input | agent | pending | pending |
| `model-fallback.ts:83` | should generate unique IDs for models without explicit ID | agent | pending | pending |
| `model-fallback.ts:101` | should preserve maxRetries configuration | agent | pending | pending |
| `model-fallback.ts:123` | should use primary model config for modelConfig (first in list) | agent | pending | pending |
| `multiple-chains.ts:99` | should run multiple chains in parallel | workflow | pending | pending |
| `nested-workflows.ts:456` | continues the parent after resuming a nested child directly | workflow | pending | pending |
| `nested-workflows.ts:482` | should execute nested workflow as a step | workflow | pending | pending |
| `nested-workflows.ts:501` | should handle failing steps in nested workflows | workflow | pending | pending |
| `nested-workflows.ts:516` | should pass data between parent and nested workflow | workflow | pending | pending |
| `nested-workflows.ts:531` | should execute nested workflow with conditions | workflow | pending | pending |
| `nested-workflows.ts:545` | should handle multiple levels of nesting | workflow | pending | pending |
| `nested-workflows.ts:561` | should execute nested workflow with state | workflow | pending | pending |
| `nested-workflows.ts:573` | should execute nested workflow with state being set by the nested workflow | workflow | pending | pending |
| `nested-workflows.ts:588` | should keep state set by a nested workflow that runs as a loop body | workflow | pending | pending |
| `network.ts:91` | routes a delegation tool-call to the named sub-agent and not its siblings | agent | pending | pending |
| `network.ts:130` | feeds the sub-agent's result into the supervisor's next model turn | agent | pending | pending |
| `network.ts:154` | invokes onDelegationStart with the delegation prompt | agent | pending | pending |
| `network.ts:183` | invokes onDelegationComplete with the sub-agent result | agent | pending | pending |
| `network.ts:212` | derives sub-agent memory identity from the caller (issue #23903) | agent | pending | pending |
| `network.ts:244` | applies onDelegationStart request-context mutations to the delegated run | agent | pending | pending |
| `network.ts:281` | bail() from onDelegationComplete stops the loop in the same iteration | agent | pending | pending |
| `network.ts:323` | surfaces a sub-agent failure to the supervisor without killing the run | agent | pending | pending |
| `observe.ts:16` | should have observe method available | agent | pending | pending |
| `observe.ts:29` | should return stream result from observe | agent | pending | pending |
| `observe.ts:52` | should support offset for efficient resume | agent | pending | pending |
| `observe.ts:74` | should support onChunk callback | agent | pending | pending |
| `observe.ts:100` | should support onFinish callback | agent | pending | pending |
| `observe.ts:124` | should support onError callback | agent | pending | pending |
| `per-step.ts:554` | should execute only first step when perStep is true | workflow | pending | pending |
| `per-step.ts:572` | should execute only one step in parallel workflow when perStep is true | workflow | pending | pending |
| `per-step.ts:597` | should execute only check step in conditional when perStep is true | workflow | pending | pending |
| `per-step.ts:620` | should execute only outer step in nested workflow when perStep is true | workflow | pending | pending |
| `per-step.ts:643` | should continue execution step by step with multiple perStep calls | workflow | pending | pending |
| `per-step.ts:660` | should pause after a step that succeeded on its retry | workflow | pending | pending |
| `per-step.ts:672` | should pause after a loop once all its iterations ran | workflow | pending | pending |
| `per-step.ts:684` | should pause a per-step run over a conditional with no matching branch | workflow | pending | pending |
| `per-step.ts:702` | should pause after a nested workflow whose step bails | workflow | pending | pending |
| `per-step.ts:728` | should end canceled when a step aborts the run | workflow | pending | pending |
| `per-step.ts:751` | Table-driven: one row per table entry (titles at per-step.ts:743 and 746) | workflow | pending | pending |
| `prepare.ts:15` | should prepare workflow input without starting execution | agent | pending | pending |
| `prepare.ts:38` | should accept string messages | agent | pending | pending |
| `prepare.ts:53` | should accept array of string messages | agent | pending | pending |
| `prepare.ts:68` | should accept message objects | agent | pending | pending |
| `prepare.ts:87` | should serialize tool metadata correctly | agent | pending | pending |
| `prepare.ts:117` | should handle memory options | agent | pending | pending |
| `prepare.ts:140` | should handle multiple tools | agent | pending | pending |
| `processor-pipeline.ts:19` | should run processInput during preparation | agent | pending | pending |
| `processor-pipeline.ts:47` | should carry output processors in the registry entry when configured | agent | pending | pending |
| `processor-pipeline.ts:75` | should carry error processors in the registry entry | agent | pending | pending |
| `processor-pipeline.ts:107` | should set hasErrorProcessors flag in workflow input | agent | pending | pending |
| `processor-pipeline.ts:133` | should handle both input and output processors | agent | pending | pending |
| `pubsub.ts:14` | should emit events to the correct topic | agent | pending | pending |
| `pubsub.ts:38` | should handle multiple event types | agent | pending | pending |
| `pubsub.ts:76` | should emit events to the correct topic based on runId | agent | pending | pending |
| `pubsub.ts:111` | should isolate events between different runs | agent | pending | pending |
| `pubsub.ts:151` | emitChunkEvent should publish chunk events | agent | pending | pending |
| `pubsub.ts:168` | emitErrorEvent should publish error events | agent | pending | pending |
| `pubsub.ts:190` | emitSuspendedEvent should publish suspended events | agent | pending | pending |
| `reasoning-memory.ts:17` | should complete stream with reasoning-capable model | agent | pending | pending |
| `reasoning-memory.ts:33` | should serialize memory config with reasoning model | agent | pending | pending |
| `reasoning-memory.ts:56` | should handle reasoning model without memory | agent | pending | pending |
| `reasoning.ts:16` | should accept model that supports reasoning | agent | pending | pending |
| `reasoning.ts:32` | should work with model that returns reasoning tokens in usage | agent | pending | pending |
| `reasoning.ts:49` | should stream reasoning-capable responses | agent | pending | pending |
| `reasoning.ts:65` | should handle interleaved text chunks | agent | pending | pending |
| `reasoning.ts:88` | should serialize workflow input for reasoning models | agent | pending | pending |
| `reasoning.ts:108` | should preserve model configuration through preparation | agent | pending | pending |
| `reasoning.ts:129` | should handle reasoning models with memory configuration | agent | pending | pending |
| `reasoning.ts:155` | should handle empty reasoning response | agent | pending | pending |
| `reasoning.ts:170` | should handle very long reasoning content | agent | pending | pending |
| `reasoning.ts:189` | should handle reasoning model with prepare | agent | pending | pending |
| `reasoning.ts:207` | should stream with V3-style model | agent | pending | pending |
| `recovery.ts:184` | discovers a run orphaned by a crashed host and re-drives it to a terminal state | agent | pending | pending |
| `recovery.ts:242` | recover(runId) resumes the in-flight LLM step and streams the completion | agent | pending | pending |
| `recovery.ts:297` | processor data chunks persisted before the crash survive recovery (#19375) | agent | pending | pending |
| `request-context-schema.ts:31` | should pass validation when requestContext matches schema | agent | pending | pending |
| `request-context-schema.ts:54` | should throw validation error when requestContext is missing required fields | agent | pending | pending |
| `request-context-schema.ts:72` | should throw validation error when requestContext has invalid field types | agent | pending | pending |
| `request-context-schema.ts:90` | should include agent ID in error message | agent | pending | pending |
| `request-context.ts:25` | should accept requestContext option in prepare | agent | pending | pending |
| `request-context.ts:45` | should accept requestContext option in stream | agent | pending | pending |
| `request-context.ts:68` | should use scarlett__resourceId and scarlett__threadId from RequestContext | agent | pending | pending |
| `request-context.ts:89` | should handle RequestContext with memory options | agent | pending | pending |
| `request-context.ts:117` | should pass requestContext to tool execute | agent | pending | pending |
| `request-context.ts:151` | should snapshot caller entries but never the framework-managed auth token | agent | pending | pending |
| `request-context.ts:186` | should handle empty RequestContext | agent | pending | pending |
| `request-context.ts:205` | should handle RequestContext with complex values | agent | pending | pending |
| `request-context.ts:232` | should handle undefined requestContext | agent | pending | pending |
| `request-context.ts:247` | should handle RequestContext with special characters in keys | agent | pending | pending |
| `restart.ts:448` | should throw error when restarting workflow that was never started | workflow | pending | pending |
| `restart.ts:461` | should restart a completed workflow execution | workflow | pending | pending |
| `restart.ts:513` | should restart workflow with multiple steps | workflow | pending | pending |
| `restart.ts:573` | should restart a failed workflow and succeed on retry | workflow | pending | pending |
| `restart.ts:626` | should restart a workflow execution that was previously active and has nested workflows | workflow | pending | pending |
| `restart.ts:754` | should successfully suspend and resume a restarted workflow execution | workflow | pending | pending |
| `restart.ts:883` | should restart workflow with parallel steps | workflow | pending | pending |
| `retry.ts:213` | should retry a step default 0 times | workflow | pending | pending |
| `retry.ts:230` | should retry a step with a custom retry config | workflow | pending | pending |
| `retry.ts:247` | should retry a step with step retries option, overriding the workflow retry config | workflow | pending | pending |
| `retry.ts:264` | should finish a resumed step whose first resumed attempt fails, using the same resume data | workflow | pending | pending |
| `run-count.ts:137` | retryCount should exist and equal zero for the first run | workflow | pending | pending |
| `run-count.ts:150` | multiple steps should have different run counts in loops | workflow | pending | pending |
| `run-count.ts:162` | a loop body that fails once in a later iteration still gets its retry | workflow | pending | pending |
| `save-and-errors.ts:16` | should complete stream with normal model | agent | pending | pending |
| `save-and-errors.ts:32` | should prepare successfully even with error model | agent | pending | pending |
| `save-and-errors.ts:48` | should handle error model via stream without crashing | agent | pending | pending |
| `schema-validation.ts:438` | should throw error if trigger data is invalid | workflow | pending | pending |
| `schema-validation.ts:454` | should use default value from inputSchema | workflow | pending | pending |
| `schema-validation.ts:469` | should throw error if inputData is invalid | workflow | pending | pending |
| `schema-validation.ts:484` | should use default value from inputSchema for step input | workflow | pending | pending |
| `schema-validation.ts:495` | should allow a steps input schema to be a subset of the previous step output schema | workflow | pending | pending |
| `schema-validation.ts:507` | should properly validate input schema when .map is used after .foreach - bug #11313 | workflow | pending | pending |
| `schema-validation.ts:530` | should throw error if inputData is invalid in workflow with .map() | workflow | pending | pending |
| `schema-validation.ts:544` | should throw error if inputData is invalid in nested workflows | workflow | pending | pending |
| `schema-validation.ts:557` | should preserve ZodError as cause when input validation fails | workflow | pending | pending |
| `schema-validation.ts:574` | should throw error if waitForEvent is used | workflow | pending | pending |
| `schema-validation.ts:609` | applies a top-level object default when inputData is omitted | workflow | pending | pending |
| `schema-validation.ts:634` | uses an explicit value over the inputSchema default | workflow | pending | pending |
| `schema-validation.ts:645` | applies a scalar inputSchema default when inputData is omitted | workflow | pending | pending |
| `schema-validation.ts:656` | accepts explicit null for a nullable inputSchema | workflow | pending | pending |
| `schema-validation.ts:667` | passes omitted inputData to the first step as undefined when validateInputs is off | workflow | pending | pending |
| `schema-validation.ts:679` | still rejects omitted inputData when the inputSchema has no default | workflow | pending | pending |
| `scorers.ts:18` | should serialize scorer config in workflow input | agent | pending | pending |
| `scorers.ts:47` | should handle returnScorerData option | agent | pending | pending |
| `scorers.ts:69` | should produce undefined scorers when none configured | agent | pending | pending |
| `scorers.ts:90` | should allow override scorers in stream options | agent | pending | pending |
| `simple-conditions.ts:341` | should follow conditional chains | workflow | pending | pending |
| `simple-conditions.ts:356` | should follow conditional chains with state | workflow | pending | pending |
| `simple-conditions.ts:371` | should handle failing dependencies | workflow | pending | pending |
| `simple-conditions.ts:396` | should support simple string conditions | workflow | pending | pending |
| `simple-conditions.ts:420` | should support custom condition functions | workflow | pending | pending |
| `skills-with-custom-processors.ts:18` | should preserve workspace in registry with skills configured | agent | pending | pending |
| `skills-with-custom-processors.ts:46` | should preserve workspace alongside input processors | agent | pending | pending |
| `stopwhen.ts:17` | should accept stopWhen callback in stream options | agent | pending | pending |
| `stopwhen.ts:48` | should handle prepare options with maxSteps | agent | pending | pending |
| `stopwhen.ts:68` | should handle stopWhen with tool execution | agent | pending | pending |
| `stopwhen.ts:101` | should combine stopWhen with maxSteps option | agent | pending | pending |
| `stopwhen.ts:122` | should handle stopWhen returning true immediately | agent | pending | pending |
| `stopwhen.ts:144` | should handle workflow input without stopWhen (non-serializable) | agent | pending | pending |
| `stopwhen.ts:168` | should handle stopWhen with empty steps array | agent | pending | pending |
| `stopwhen.ts:193` | should accept stopWhen callback in stream options | agent | pending | pending |
| `stopwhen.ts:213` | should handle async stopWhen callback | agent | pending | pending |
| `storage.ts:340` | should get workflow runs from storage | workflow | pending | pending |
| `storage.ts:367` | should get and delete workflow run by id from storage | workflow | pending | pending |
| `storage.ts:391` | should return the same parallel result from execute and from storage | workflow | pending | pending |
| `storage.ts:407` | should persist resourceId when creating workflow runs | workflow | pending | pending |
| `storage.ts:428` | should preserve resourceId when resuming a suspended workflow | workflow | pending | pending |
| `storage.ts:462` | should pass resourceId in every run write during loop execution | workflow | pending | pending |
| `storage.ts:494` | should return only requested fields when fields option is specified | workflow | pending | pending |
| `storage.ts:528` | should exclude nested workflow steps when withNestedWorkflows is false | workflow | pending | pending |
| `storage.ts:556` | should use shouldPersistSnapshot option | workflow | pending | pending |
| `stream-id.ts:16` | should return a runId from stream | agent | pending | pending |
| `stream-id.ts:34` | should generate messageId in workflow input | agent | pending | pending |
| `stream-id.ts:50` | should generate unique runIds across agents | agent | pending | pending |
| `stream-until-idle.ts:39` | falls through to a plain stream when no bg manager or memory is configured | agent | pending | pending |
| `stream-until-idle.ts:58` | closes after the initial turn when no background tasks were dispatched | agent | pending | pending |
| `stream-until-idle.ts:81` | returns a AgentApiModelOutput-shaped result (text, consumeStream, fullStream) | agent | pending | pending |
| `stream.ts:14` | should stream text response and invoke onChunk callback | agent | pending | pending |
| `stream.ts:41` | should stream multiple text chunks | agent | pending | pending |
| `stream.ts:63` | should return runId and allow cleanup | agent | pending | pending |
| `stream.ts:86` | should create fully serializable workflow input | agent | pending | pending |
| `stream.ts:111` | should serialize execution options | agent | pending | pending |
| `streaming.ts:670` | should execute workflow that could be streamed | workflow | pending | pending |
| `streaming.ts:686` | should track step execution order in workflow result | workflow | pending | pending |
| `streaming.ts:700` | should execute workflow with state that could be streamed | workflow | pending | pending |
| `streaming.ts:718` | should execute workflow with parallel steps that could be streamed | workflow | pending | pending |
| `streaming.ts:739` | should execute workflow that suspends (streamable without closing) | workflow | pending | pending |
| `streaming.ts:760` | should produce correct streamLegacy events | workflow | pending | pending |
| `streaming.ts:793` | should generate stream with detailed event structure (streamLegacy) | workflow | pending | pending |
| `streaming.ts:884` | should produce correct stream() events | workflow | pending | pending |
| `streaming.ts:909` | should handle streaming suspend and resume flow | workflow | pending | pending |
| `streaming.ts:962` | should handle basic suspend and resume flow (streamLegacy) | workflow | pending | pending |
| `streaming.ts:1017` | should handle custom event emission using writer | workflow | pending | pending |
| `streaming.ts:1054` | should preserve error details in streaming workflow | workflow | pending | pending |
| `streaming.ts:1083` | should be able to use an agent as a step with detailed events (streamLegacy) | workflow | pending | pending |
| `streaming.ts:1103` | should be able to use an agent as a step with detailed events (streamLegacy) | workflow | pending | pending |
| `streaming.ts:1440` | should be able to use an agent as a step (stream) | workflow | pending | pending |
| `streaming.ts:1486` | should pass agentOptions when wrapping agent with createStep | workflow | pending | pending |
| `streaming.ts:1515` | should pass agentOptions with callbacks when wrapping agent with createStep | workflow | pending | pending |
| `streaming.ts:1598` | should be able to use an agent as a step with detailed events (stream vNext) | workflow | pending | pending |
| `streaming.ts:1735` | should be able to use an agent as a step (non-streaming) | workflow | pending | pending |
| `streaming.ts:1866` | should be able to use an agent as a step via an agent API instance | workflow | pending | pending |
| `streaming.ts:1993` | should bubble up tripwire from agent input processor to workflow result | workflow | pending | pending |
| `streaming.ts:2080` | should return tripwire status when streaming agent in workflow | workflow | pending | pending |
| `streaming.ts:2177` | should handle tripwire from output stream processor in agent within workflow | workflow | pending | pending |
| `streaming.ts:2263` | should pass structured output from agent step to next step with correct types | workflow | pending | pending |
| `structured-output.ts:16` | should support ZodSchema structured output type | agent | pending | pending |
| `structured-output.ts:51` | should handle array schemas wrapped in elements | agent | pending | pending |
| `structured-output.ts:85` | should support JSONSchema7 structured output type | agent | pending | pending |
| `structured-output.ts:130` | should stream structured output correctly in chunks | agent | pending | pending |
| `structured-output.ts:160` | should handle complex nested object schemas in stream | agent | pending | pending |
| `structured-output.ts:212` | should handle empty object schemas | agent | pending | pending |
| `structured-output.ts:231` | should handle schemas with optional fields | agent | pending | pending |
| `structured-output.ts:254` | should handle schemas with union types | agent | pending | pending |
| `structured-output.ts:285` | should include structuredOutput schema info in workflow input serialization | agent | pending | pending |
| `structured-output.ts:315` | should properly serialize complex schemas with descriptions | agent | pending | pending |
| `suspend-resume.ts:3001` | should return the correct runId | workflow | pending | pending |
| `suspend-resume.ts:3010` | should suspend workflow when suspend is called | workflow | pending | pending |
| `suspend-resume.ts:3028` | should handle suspend with empty payload | workflow | pending | pending |
| `suspend-resume.ts:3039` | should suspend with typed payload and suspendSchema | workflow | pending | pending |
| `suspend-resume.ts:3056` | should not execute steps after suspended step | workflow | pending | pending |
| `suspend-resume.ts:3079` | should handle suspend in conditional branch | workflow | pending | pending |
| `suspend-resume.ts:3101` | should suspend workflow with state modifications | workflow | pending | pending |
| `suspend-resume.ts:3122` | should remain suspended when one of parallel steps suspends | workflow | pending | pending |
| `suspend-resume.ts:3145` | should complete parallel workflow when no steps suspend | workflow | pending | pending |
| `suspend-resume.ts:3166` | should propagate suspend from nested workflow | workflow | pending | pending |
| `suspend-resume.ts:3189` | should handle basic suspend and resume flow | workflow | pending | pending |
| `suspend-resume.ts:3221` | should keep a run resumable when it suspends again and release it after completion | workflow | pending | pending |
| `suspend-resume.ts:3254` | should handle suspend and resume using resumeLabel | workflow | pending | pending |
| `suspend-resume.ts:3287` | should preserve state across suspend and resume cycles | workflow | pending | pending |
| `suspend-resume.ts:3335` | should handle multiple suspend/resume cycles in parallel workflow | workflow | pending | pending |
| `suspend-resume.ts:3372` | should throw error when multiple steps are suspended and no step specified | workflow | pending | pending |
| `suspend-resume.ts:3413` | should support both explicit step resume and auto-resume | workflow | pending | pending |
| `suspend-resume.ts:3459` | should maintain correct step status after resuming in branching workflows | workflow | pending | pending |
| `suspend-resume.ts:3517` | should handle basic suspend and resume in a dountil workflow | workflow | pending | pending |
| `suspend-resume.ts:3561` | should have access to the correct input value when resuming in a loop | workflow | pending | pending |
| `suspend-resume.ts:3599` | should have access to the correct inputValue when resuming a step preceded by a .map step | workflow | pending | pending |
| `suspend-resume.ts:3657` | should suspend and resume in foreach loop | workflow | pending | pending |
| `suspend-resume.ts:3699` | should suspend and resume when running concurrent foreach | workflow | pending | pending |
| `suspend-resume.ts:3730` | should suspend and resume with forEachIndex | workflow | pending | pending |
| `suspend-resume.ts:3778` | should suspend and resume provided label when running all items concurrency for loop | workflow | pending | pending |
| `suspend-resume.ts:3826` | should suspend and resume when running a partial item concurrency for loop | workflow | pending | pending |
| `suspend-resume.ts:3866` | should suspend and resume provided index when running a partial item concurrency for loop | workflow | pending | pending |
| `suspend-resume.ts:3932` | should give each foreach item its own suspend data when the items are resumed one by one | workflow | pending | pending |
| `suspend-resume.ts:3958` | should give each foreach item its own suspend data when all items are resumed at once | workflow | pending | pending |
| `suspend-resume.ts:3978` | should give each suspended foreach item its own suspend data when all items are resumed before every item ran | workflow | pending | pending |
| `suspend-resume.ts:3999` | should give a foreach item started after a resume no suspend data | workflow | pending | pending |
| `suspend-resume.ts:4019` | should be able to resume suspended nested workflow step | workflow | pending | pending |
| `suspend-resume.ts:4063` | should be able to resume suspended nested workflow step with label | workflow | pending | pending |
| `suspend-resume.ts:4108` | should handle consecutive nested workflows with suspend/resume | workflow | pending | pending |
| `suspend-resume.ts:4166` | should remain suspended when only one of multiple parallel suspended steps is resumed - #6418 | workflow | pending | pending |
| `suspend-resume.ts:4210` | should work with requestContext - bug #4442 | workflow | pending | pending |
| `suspend-resume.ts:4235` | should maintain correct step status after resuming in branching workflows - #6419 | workflow | pending | pending |
| `suspend-resume.ts:4291` | should have access to the correct input value when resuming in a loop - bug #6669 | workflow | pending | pending |
| `suspend-resume.ts:4331` | should handle basic suspend and resume in nested dountil workflow - bug #5650 | workflow | pending | pending |
| `suspend-resume.ts:4362` | should auto-resume without specifying step parameter when only one step is suspended | workflow | pending | pending |
| `suspend-resume.ts:4387` | should use resumeSchema defaults when resuming with empty data | workflow | pending | pending |
| `suspend-resume.ts:4414` | should handle consecutive parallel chains with merged outputs | workflow | pending | pending |
| `suspend-resume.ts:4434` | should throw error when resuming a non-suspended workflow | workflow | pending | pending |
| `suspend-resume.ts:4462` | should throw error when resuming with invalid data then succeed with valid data | workflow | pending | pending |
| `suspend-resume.ts:4503` | should throw error when you try to resume a workflow step that is not suspended | workflow | pending | pending |
| `suspend-resume.ts:4544` | should be able to suspend nested workflow step | workflow | pending | pending |
| `suspend-resume.ts:4584` | should be able to resume suspended nested workflow step with only nested workflow step provided | workflow | pending | pending |
| `suspend-resume.ts:4623` | should preserve request context in nested workflows after suspend/resume | workflow | pending | pending |
| `suspend-resume.ts:4650` | should be able to suspend nested workflow step in a nested workflow step | workflow | pending | pending |
| `suspend-resume.ts:4699` | should not execute incorrect branches after resuming from suspended nested workflow | workflow | pending | pending |
| `suspend-resume.ts:4762` | should pass correct inputData to branch condition when resuming after map | workflow | pending | pending |
| `suspend-resume.ts:4799` | should provide access to suspendData in workflow step on resume | workflow | pending | pending |
| `suspend-resume.ts:4826` | should not duplicate step IDs in stepExecutionPath after suspend/resume | workflow | pending | pending |
| `time-travel.ts:1555` | should execute a sleep step | workflow | pending | pending |
| `time-travel.ts:1577` | should execute a sleep step with fn parameter | workflow | pending | pending |
| `time-travel.ts:1594` | should handle sleep in conditional branch | workflow | pending | pending |
| `time-travel.ts:1614` | should preserve step results across sleep | workflow | pending | pending |
| `time-travel.ts:1634` | should execute a sleepUntil step | workflow | pending | pending |
| `time-travel.ts:1656` | should execute a sleepUntil step with fn parameter | workflow | pending | pending |
| `time-travel.ts:1674` | should timeTravel a workflow execution | workflow | pending | pending |
| `time-travel.ts:1702` | should timeTravel workflow execution for workflow with parallel steps | workflow | pending | pending |
| `time-travel.ts:1740` | should timeTravel a workflow execution and run only one step when perStep is true | workflow | pending | pending |
| `time-travel.ts:1777` | should timeTravel a workflow execution that was previously ran | workflow | pending | pending |
| `time-travel.ts:1816` | should timeTravel a workflow execution that has nested workflows | workflow | pending | pending |
| `time-travel.ts:1848` | should successfully suspend and resume a timeTravelled workflow execution | workflow | pending | pending |
| `time-travel.ts:1876` | should timeTravel to step in conditional chains | workflow | pending | pending |
| `time-travel.ts:1908` | should timeTravel workflow execution for a do-until workflow | workflow | pending | pending |
| `time-travel.ts:1938` | should continue a %s loop (%s) iterationCount when time travelling to a failed iteration | workflow | pending | pending |
| `time-travel.ts:1962` | should continue a %s loop (%s) iterationCount when time travelling to a suspended iteration with resumeData | workflow | pending | pending |
| `time-travel.ts:1986` | should continue a %s loop iterationCount when time travelling into a failed nested workflow iteration | workflow | pending | pending |
| `time-travel.ts:2008` | should feed a %s loop the caller-supplied previous step output when time travelling to a failed iteration | workflow | pending | pending |
| `time-travel.ts:2039` | should replay a whole %s loop when time travelling to the body of a completed loop | workflow | pending | pending |
| `time-travel.ts:2060` | should replay a whole %s loop when time travelling to a step before a suspended loop | workflow | pending | pending |
| `time-travel.ts:2080` | should reject a caller-supplied loop iterationCount of %s | workflow | pending | pending |
| `time-travel.ts:2109` | should timeTravel previously ran workflow with perStep | workflow | pending | pending |
| `time-travel.ts:2147` | should timeTravel parallel steps with perStep | workflow | pending | pending |
| `time-travel.ts:2185` | should timeTravel conditional chains with perStep | workflow | pending | pending |
| `time-travel.ts:2219` | should throw error if trying to timetravel to a non-existent step | workflow | pending | pending |
| `time-travel.ts:2246` | should throw error if trying to timetravel a workflow execution that is still running | workflow | pending | pending |
| `time-travel.ts:2310` | should throw error if validateInputs is true and trying to timetravel with invalid inputData | workflow | pending | pending |
| `time-travel.ts:2330` | should timetravel a suspended workflow execution | workflow | pending | pending |
| `time-travel.ts:2370` | replays explicit null input under a nullable inputSchema | workflow | pending | pending |
| `time-travel.ts:2385` | replays omitted input under an optional inputSchema | workflow | pending | pending |
| `time-travel.ts:2399` | uses new inputData passed to time travel over the stored null input | workflow | pending | pending |
| `time-travel.ts:2414` | uses an explicit null inputData passed to time travel over a stored value | workflow | pending | pending |
| `time-travel.ts:2429` | keeps the parent input when inputData \$override targets a nested first step | workflow | pending | pending |
| `time-travel.ts:2451` | replays a failed step with the state the earlier steps set when the retry \$retry (#30022) | workflow | pending | pending |
| `time-travel.ts:2476` | replays a failed step with the state the earlier steps set when the retry \$retry (#30022) | workflow | pending | pending |
| `time-travel.ts:2519` | replays a failed step with an explicit initialState when one is passed (#30022) | workflow | pending | pending |
| `time-travel.ts:2547` | replays a failed nested step with the state the parent steps set (#30022) | workflow | pending | pending |
| `time-travel.ts:2600` | should deliver \${label} to the suspended step when time traveling from \${step} | workflow | pending | pending |
| `time-travel.ts:2615` | should leave the step suspended when time travel omits resumeData | workflow | pending | pending |
| `time-travel.ts:2627` | should not deliver a falsy value that fails the resumeSchema | workflow | pending | pending |
| `title-generation.ts:16` | should complete stream with agent that could trigger title generation | agent | pending | pending |
| `title-generation.ts:37` | should serialize thread metadata in prepare | agent | pending | pending |
| `title-generation.ts:56` | should prepare without memory options | agent | pending | pending |
| `tool-approval.ts:17` | should include requireToolApproval in workflow options when set globally | agent | pending | pending |
| `tool-approval.ts:43` | should set requireToolApproval to false by default | agent | pending | pending |
| `tool-approval.ts:68` | should register tool with requireApproval flag | agent | pending | pending |
| `tool-approval.ts:94` | should handle multiple tools with mixed approval requirements | agent | pending | pending |
| `tool-approval.ts:133` | should serialize tool approval state in workflow input | agent | pending | pending |
| `tool-approval.ts:163` | should handle tool approval with autoResumeSuspendedTools option | agent | pending | pending |
| `tool-approval.ts:193` | should stream with requireToolApproval option | agent | pending | pending |
| `tool-approval.ts:221` | should include onSuspended callback option in stream | agent | pending | pending |
| `tool-approval.ts:253` | should preserve tool metadata through workflow input | agent | pending | pending |
| `tool-approval.ts:288` | should propagate defaultOptions.requireToolApproval | agent | pending | pending |
| `tool-concurrency.ts:18` | should include toolCallConcurrency in workflow options | agent | pending | pending |
| `tool-concurrency.ts:53` | should prepare with tool when toolCallConcurrency not specified | agent | pending | pending |
| `tool-concurrency.ts:76` | should set toolCallConcurrency to 1 for sequential execution | agent | pending | pending |
| `tool-concurrency.ts:113` | should force sequential execution when requireToolApproval is true | agent | pending | pending |
| `tool-concurrency.ts:150` | should handle tool-level requireApproval affecting concurrency | agent | pending | pending |
| `tool-concurrency.ts:188` | should handle suspendSchema affecting concurrency | agent | pending | pending |
| `tool-concurrency.ts:227` | should handle negative toolCallConcurrency gracefully | agent | pending | pending |
| `tool-concurrency.ts:244` | should handle zero toolCallConcurrency | agent | pending | pending |
| `tool-concurrency.ts:261` | should handle very high toolCallConcurrency | agent | pending | pending |
| `tool-concurrency.ts:306` | should serialize toolCallConcurrency in workflow input | agent | pending | pending |
| `tool-suspension.ts:17` | should register tool with suspendSchema and resumeSchema | agent | pending | pending |
| `tool-suspension.ts:56` | should serialize suspendSchema and resumeSchema in workflow input | agent | pending | pending |
| `tool-suspension.ts:92` | should handle streaming with suspendable tool | agent | pending | pending |
| `tool-suspension.ts:123` | should support autoResumeSuspendedTools option | agent | pending | pending |
| `tool-suspension.ts:152` | should handle multiple tools with suspension capabilities | agent | pending | pending |
| `tool-suspension.ts:194` | should handle tool chain where one suspends | agent | pending | pending |
| `tool-suspension.ts:232` | should preserve memory context through suspension | agent | pending | pending |
| `tool-suspension.ts:267` | should include suspension-related options in workflow input | agent | pending | pending |
| `tool-suspension.ts:296` | should handle complex suspend/resume schema types | agent | pending | pending |
| `tool-suspension.ts:340` | should handle tool without suspendSchema executing normally | agent | pending | pending |
| `tool-suspension.ts:364` | should handle mixed tools - some with suspension, some without | agent | pending | pending |
| `tool-workflow-execution.ts:32` | should suspend workflow when tool requires approval | agent | pending | pending |
| `tool-workflow-execution.ts:68` | should resume and complete after tool approval | agent | pending | pending |
| `tool-workflow-execution.ts:117` | should complete with denial result when tool approval is denied | agent | pending | pending |
| `tool-workflow-execution.ts:168` | should suspend workflow when tool calls suspend() | agent | pending | pending |
| `tool-workflow-execution.ts:206` | should resume and complete after in-execution suspension | agent | pending | pending |
| `tool-workflow-execution.ts:262` | should execute a single tool call and complete | agent | pending | pending |
| `tool-workflow-execution.ts:302` | should execute multiple tool calls and complete | agent | pending | pending |
| `tool-workflow-execution.ts:355` | should handle tool errors gracefully | agent | pending | pending |
| `tools.ts:18` | should accept tools in agent config | agent | pending | pending |
| `tools.ts:39` | should accept multiple tools | agent | pending | pending |
| `tools.ts:70` | should serialize tool metadata in workflow input | agent | pending | pending |
| `tools.ts:106` | should handle tools with complex input schemas | agent | pending | pending |
| `tracing.ts:132` | should provide tracingContext to step execution | workflow | pending | pending |
| `tracing.ts:145` | should provide full TypeScript support for tracingContext | workflow | pending | pending |
| `tracing.ts:163` | should provide tracingContext to all steps in workflow | workflow | pending | pending |
| `uimessage.ts:16` | should accept UIMessageWithMetadata in prepare | agent | pending | pending |
| `uimessage.ts:42` | should handle messages with and without metadata | agent | pending | pending |
| `uimessage.ts:68` | should preserve metadata through workflow serialization | agent | pending | pending |
| `uimessage.ts:102` | should handle content as string | agent | pending | pending |
| `uimessage.ts:122` | should handle content as array of parts | agent | pending | pending |
| `uimessage.ts:145` | should handle empty content | agent | pending | pending |
| `uimessage.ts:167` | should stream with UIMessageWithMetadata input | agent | pending | pending |
| `uimessage.ts:193` | should handle metadata with nested objects | agent | pending | pending |
| `uimessage.ts:231` | should handle metadata with special characters | agent | pending | pending |
| `uimessage.ts:258` | should handle null/undefined metadata values | agent | pending | pending |
| `uimessage.ts:286` | should handle message ID variations | agent | pending | pending |
| `uimessage.ts:322` | should handle assistant messages with metadata | agent | pending | pending |
| `usage.ts:15` | should include usage data in workflow input initialization | agent | pending | pending |
| `usage.ts:31` | should track model configuration in workflow input | agent | pending | pending |
| `usage.ts:50` | should pass includeRawChunks option to workflow | agent | pending | pending |
| `usage.ts:67` | should pass model settings including temperature | agent | pending | pending |
| `usage.ts:88` | should initialize with zero accumulated usage | agent | pending | pending |
| `usage.ts:106` | should prepare workflow with correct structure for accumulation | agent | pending | pending |
| `usage.ts:126` | should handle multiple prepare calls independently | agent | pending | pending |
| `usage.ts:150` | should pass temperature setting | agent | pending | pending |
| `usage.ts:167` | should handle missing model settings | agent | pending | pending |
| `usage.ts:182` | should serialize model config correctly | agent | pending | pending |
| `usage.ts:203` | should pass maxProcessorRetries to workflow input | agent | pending | pending |
| `usage.ts:220` | should default maxProcessorRetries to undefined when not specified | agent | pending | pending |
| `v3-features.ts:16` | should serialize model config with version info | agent | pending | pending |
| `v3-features.ts:33` | should complete stream with model | agent | pending | pending |
| `variable-resolution.ts:1149` | should resolve trigger data | workflow | pending | pending |
| `variable-resolution.ts:1200` | should provide access to step results via getStepResult helper | workflow | pending | pending |
| `variable-resolution.ts:1282` | resolves to the same values as getStepResult in a step execute | workflow | pending | pending |
| `variable-resolution.ts:1306` | is available in branch conditions | workflow | pending | pending |
| `variable-resolution.ts:1316` | sees the latest iteration in dowhile and dountil conditions | workflow | pending | pending |
| `variable-resolution.ts:1326` | is available in sleep and sleepUntil fns | workflow | pending | pending |
| `variable-resolution.ts:1336` | is available in a .map(fn) mapping | workflow | pending | pending |
| `variable-resolution.ts:1347` | resolves to the state or only the named keys, with the step's own setState changes | workflow | pending | pending |
| `variable-resolution.ts:1368` | is available in loop predicates, sleep fns, .map fns and branch conditions | workflow | pending | pending |
| `variable-resolution.ts:1387` | matches the sync state field | workflow | pending | pending |
| `variable-resolution.ts:1400` | should resolve trigger data from context | workflow | pending | pending |
| `variable-resolution.ts:1442` | should resolve trigger data from getInitData | workflow | pending | pending |
| `variable-resolution.ts:1505` | should resolve variables from previous steps via .map() | workflow | pending | pending |
| `variable-resolution.ts:1568` | should resolve inputs from previous steps that are not objects | workflow | pending | pending |
| `variable-resolution.ts:1621` | should resolve inputs from previous steps that are arrays | workflow | pending | pending |
| `variable-resolution.ts:1674` | should resolve constant values via .map() | workflow | pending | pending |
| `variable-resolution.ts:1739` | should resolve fully dynamic input via .map() | workflow | pending | pending |
| `variable-resolution.ts:1800` | should resolve trigger data and DI requestContext values via .map() | workflow | pending | pending |
| `variable-resolution.ts:1824` | should resolve dynamic mappings via .map() | workflow | pending | pending |
| `variable-resolution.ts:1851` | should resolve dynamic mappings via .map() with custom step id | workflow | pending | pending |
| `variable-resolution.ts:1890` | interpolates \${inputData.<path>} | workflow | pending | pending |
| `variable-resolution.ts:1902` | interpolates \${initData.<path>}, \${inputData.<path>}, \${state.<path>}, \${requestContext.<key>} | workflow | pending | pending |
| `variable-resolution.ts:1915` | interpolates \${stepResults.<stepId>.<path>} for a non-adjacent step | workflow | pending | pending |
| `variable-resolution.ts:1927` | renders null/undefined placeholder values as empty string | workflow | pending | pending |
| `variable-resolution.ts:1943` | JSON-stringifies a placeholder value that resolves to an object/array | workflow | pending | pending |
| `variable-resolution.ts:1955` | throws when stepResults references a non-existent step | workflow | pending | pending |
| `variable-resolution.ts:1969` | resolves an empty template to an empty string | workflow | pending | pending |
| `variable-resolution.ts:1978` | passes through templates with no placeholders verbatim | workflow | pending | pending |
| `variable-resolution.ts:1986` | handles adjacent placeholders, placeholder-at-start, and placeholder-at-end | workflow | pending | pending |
| `variable-resolution.ts:2001` | leaves a stray `\$` in the literal portion alone | workflow | pending | pending |
| `variable-resolution.ts:2009` | supports numeric path segments (array indexing via JS coercion) | workflow | pending | pending |
| `variable-resolution.ts:2017` | preserves newlines in multiline templates | workflow | pending | pending |
| `variable-resolution.ts:2028` | resolves templates longer than the 1000-char serialization cap | workflow | pending | pending |
| `variable-resolution.ts:2043` | throws at workflow-definition time when a placeholder has whitespace inside | workflow | pending | pending |
| `variable-resolution.ts:2061` | throws at workflow-definition time when a placeholder is empty | workflow | pending | pending |
| `variable-resolution.ts:2079` | throws at workflow-definition time on an unknown namespace | workflow | pending | pending |
| `variable-resolution.ts:2097` | accepts a bare \${stepResults.<stepId>} placeholder at workflow-definition time (scalar path) | workflow | pending | pending |
| `variable-resolution.ts:2115` | throws at workflow-definition time when stepResults placeholder has no step id | workflow | pending | pending |
| `version-overrides.ts:19` | should pass requestContext-level versions through preparation | agent | pending | pending |
| `version-overrides.ts:45` | should accept versions in stream options | agent | pending | pending |
| `workflow-runs.ts:185` | should track workflow run status | workflow | pending | pending |
| `workflow-runs.ts:194` | should track workflow run with multiple steps | workflow | pending | pending |
| `workflow-runs.ts:209` | should execute multiple runs of a workflow | workflow | pending | pending |
| `workflow-runs.ts:228` | should use provided runId | workflow | pending | pending |
| `working-memory-context.ts:18` | should propagate thread and resource in prepare | agent | pending | pending |
| `working-memory-context.ts:38` | should exclude thread/resource when no memory options | agent | pending | pending |
| `working-memory-context.ts:53` | should serialize custom tools alongside memory options | agent | pending | pending |
| `workspace.ts:20` | should store workspace in registry during preparation | agent | pending | pending |
| `workspace.ts:51` | should pass workspace to tool execution context | agent | pending | pending |
| `workspace.ts:105` | should work without workspace configured | agent | pending | pending |
| `workspace.ts:128` | should pass undefined workspace to tools when not configured | agent | pending | pending |
