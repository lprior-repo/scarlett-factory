# Mastra workflow test corpus

Inventory of every `it` in the Mastra workflow test utilities. One row per source case site.

- Upstream: `mastra-ai/mastra`, revision `fa6d89490e8eb6451d329397271e4d48269b37a0`
- Path: `workflows/_test-utils/src/domains/` (all `*.ts` files, no other Mastra directory)
- Total case sites: **625** in **73** files, with **0** `test(` calls.
- Breakdown: `it(` 408, `it.each` 3, `it.skip` 1, `it.skipIf(...)` 213. Each `it.skipIf` counts as one site, and each `it.each` or table-driven site counts as one row, even where it expands to several runs.
- Search commands: `grep -rE '^\s*it[.(]' workflows/_test-utils/src/domains | wc -l` gives 625. `grep -rEc '^\s*it\(' ... ` gives 408, `grep -rE '^\s*it\.each'` gives 3, `grep -rE '^\s*it\.skip\('` gives 1, `grep -rE '^\s*it\.skipIf'` gives 213.
- Earlier draft: the count of 108 is incorrect. The correct figure is 625.
- Behaviour sentences are restated from each upstream test title; the test bodies were not read one by one. Class and Covering test are left as `pending`.

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `abort.ts:336` | should provide abort signal to step execute function | Should provide abort signal to step execute function. | pending | pending |
| `abort.ts:346` | should provide abort function to step execute function | Should provide abort function to step execute function. | pending | pending |
| `abort.ts:357` | should abort workflow when abort function is called | Should abort workflow when abort function is called. | pending | pending |
| `abort.ts:371` | should prepare workflow for immediate abort | Should prepare workflow for immediate abort. | pending | pending |
| `abort.ts:385` | should provide abort signal that can be listened to during step execution | Should provide abort signal that can be listened to during step execution. | pending | pending |
| `abort.ts:407` | should have nested workflow setup for abort propagation testing | Should have nested workflow setup for abort propagation testing. | pending | pending |
| `abort.ts:426` | should suspend workflow that can be canceled | Should suspend workflow that can be canceled. | pending | pending |
| `advanced-durable-only.ts:24` | should store model in registry for runtime access | Should store model in registry for runtime access. | pending | pending |
| `advanced-durable-only.ts:44` | should handle multiple concurrent prepare calls | Should handle multiple concurrent prepare calls. | pending | pending |
| `advanced-durable-only.ts:68` | should isolate registry entries between runs | Should isolate registry entries between runs. | pending | pending |
| `advanced-durable-only.ts:105` | should provide access to wrapped agent | Should provide access to wrapped agent. | pending | pending |
| `advanced-durable-only.ts:123` | should handle multiple concurrent prepare calls | Should handle multiple concurrent prepare calls. | pending | pending |
| `advanced-durable-only.ts:143` | should handle MessageList serialization and deserialization | Should handle MessageList serialization and deserialization. | pending | pending |
| `advanced.ts:24` | should include agent instructions in workflow input | Should include agent instructions in workflow input. | pending | pending |
| `advanced.ts:40` | should handle array instructions | Should handle array instructions. | pending | pending |
| `advanced.ts:54` | should handle empty instructions | Should handle empty instructions. | pending | pending |
| `advanced.ts:68` | should handle instructions override in stream options | Should handle instructions override in stream options. | pending | pending |
| `advanced.ts:87` | should include context messages in workflow input | Should include context messages in workflow input. | pending | pending |
| `advanced.ts:104` | should handle string context | Should handle string context. | pending | pending |
| `advanced.ts:123` | should handle string message input | Should handle string message input. | pending | pending |
| `advanced.ts:139` | should handle array of strings | Should handle array of strings. | pending | pending |
| `advanced.ts:154` | should handle message objects with role and content | Should handle message objects with role and content. | pending | pending |
| `advanced.ts:173` | should handle array message format | Should handle array message format. | pending | pending |
| `advanced.ts:188` | should handle empty content messages | Should handle empty content messages. | pending | pending |
| `advanced.ts:203` | should handle multi-part content messages | Should handle multi-part content messages. | pending | pending |
| `advanced.ts:226` | should create fully JSON-serializable workflow input | Should create fully JSON-serializable workflow input. | pending | pending |
| `advanced.ts:267` | should serialize model configuration correctly | Should serialize model configuration correctly. | pending | pending |
| `advanced.ts:288` | should serialize state with memory info correctly | Should serialize state with memory info correctly. | pending | pending |
| `advanced.ts:312` | should serialize options correctly | Should serialize options correctly. | pending | pending |
| `advanced.ts:340` | should handle complex tool metadata serialization | Should handle complex tool metadata serialization. | pending | pending |
| `advanced.ts:381` | should extract model provider and modelId | Should extract model provider and modelId. | pending | pending |
| `advanced.ts:399` | should use explicit name when provided | Should use explicit name when provided. | pending | pending |
| `advanced.ts:418` | should use ID as name when name not provided | Should use ID as name when name not provided. | pending | pending |
| `advanced.ts:432` | should handle special characters in ID | Should handle special characters in ID. | pending | pending |
| `advanced.ts:450` | should generate unique runIds for each prepare call | Should generate unique runIds for each prepare call. | pending | pending |
| `advanced.ts:474` | should generate unique messageIds for each prepare call | Should generate unique messageIds for each prepare call. | pending | pending |
| `advanced.ts:496` | should allow custom runId via options | Should allow custom runId via options. | pending | pending |
| `agent-id-context.ts:28` | should populate context.agent.agentId with the agent id when agent calls a tool | Should populate context.agent.agentId with the agent id when agent calls a tool. | pending | pending |
| `agent-step.ts:453` | should execute workflow with step that simulates agent behavior | Should execute workflow with step that simulates agent behavior. | pending | pending |
| `agent-step.ts:465` | should chain steps before and after agent-like step | Should chain steps before and after agent-like step. | pending | pending |
| `agent-step.ts:485` | should handle agent step errors gracefully | Should handle agent step errors gracefully. | pending | pending |
| `agent-step.ts:501` | should execute agent-like steps in parallel | Should execute agent-like steps in parallel. | pending | pending |
| `agent-step.ts:526` | should execute agent-like nested workflow as a step | Should execute agent-like nested workflow as a step. | pending | pending |
| `agent-step.ts:546` | should handle agent-like step in deeply nested workflow | Should handle agent-like step in deeply nested workflow. | pending | pending |
| `agent-step.ts:567` | should pass options through to agent-like step | Should pass options through to agent-like step. | pending | pending |
| `agent-step.ts:590` | should be able to use an agent as a step via mastra instance | Should be able to use an agent as a step via mastra instance. | pending | pending |
| `agent-step.ts:738` | should be able to use an agent as a step in nested workflow via mastra instance | Should be able to use an agent as a step in nested workflow via mastra instance. | pending | pending |
| `agent-step.ts:884` | should execute an agent via the .agent() builder | Should execute an agent via the .agent() builder. | pending | pending |
| `agent-step.ts:897` | should run the same agent twice under distinct step ids | Should run the same agent twice under distinct step ids. | pending | pending |
| `agent-step.ts:913` | should execute an agent via .then(createStep(agent)) | Should execute an agent via .then(createStep(agent)). | pending | pending |
| `agent-step.ts:925` | should resolve a string-id agent from the Mastra registry at execution | Should resolve a string-id agent from the Mastra registry at execution. | pending | pending |
| `background-tasks.ts:20` | should serialize skipBgTaskWait flag in workflow input options | Should serialize skipBgTaskWait flag in workflow input options. | pending | pending |
| `background-tasks.ts:40` | should not set skipBgTaskWait when not provided | Should not set skipBgTaskWait when not provided. | pending | pending |
| `background-tasks.ts:58` | should stash backgroundTaskManager in registry entry when mastra has bg tasks enabled | Should stash backgroundTaskManager in registry entry when mastra has bg tasks enabled. | pending | pending |
| `background-tasks.ts:87` | should include backgroundTaskPending in iteration state schema | Should include backgroundTaskPending in iteration state schema. | pending | pending |
| `basic-execution.ts:441` | should execute a single step workflow successfully | Should execute a single step workflow successfully. | pending | pending |
| `basic-execution.ts:454` | should start workflow and complete successfully | Should start workflow and complete successfully. | pending | pending |
| `basic-execution.ts:466` | should execute multiple runs of a workflow | Should execute multiple runs of a workflow. | pending | pending |
| `basic-execution.ts:488` | should execute a single step workflow successfully with state | Should execute a single step workflow successfully with state. | pending | pending |
| `basic-execution.ts:500` | should merge updateState calls that pass only the keys they change | Should merge updateState calls that pass only the keys they change. | pending | pending |
| `basic-execution.ts:508` | should keep updateState keys from each parallel branch | Should keep updateState keys from each parallel branch. | pending | pending |
| `basic-execution.ts:516` | should fail a step whose updateState breaks the state schema | Should fail a step whose updateState breaks the state schema. | pending | pending |
| `basic-execution.ts:527` | should execute multiple steps in sequence | Should execute multiple steps in sequence. | pending | pending |
| `basic-execution.ts:544` | should execute multiple steps in parallel | Should execute multiple steps in parallel. | pending | pending |
| `basic-execution.ts:561` | should be able to bail workflow execution | Should be able to bail workflow execution. | pending | pending |
| `basic-execution.ts:584` | should have runId in the step execute function | Should have runId in the step execute function. | pending | pending |
| `basic-execution.ts:593` | should execute multiple steps in parallel with state | Should execute multiple steps in parallel with state. | pending | pending |
| `basic-execution.ts:608` | should have access to typed workflow results | Should have access to typed workflow results. | pending | pending |
| `basic-execution.ts:616` | should pass input data through to steps | Should pass input data through to steps. | pending | pending |
| `basic-execution.ts:624` | should throw error when execution flow not defined | Should throw error when execution flow not defined. | pending | pending |
| `basic-execution.ts:645` | should throw error when execution graph is not committed | Should throw error when execution graph is not committed. | pending | pending |
| `basic-execution.ts:673` | should handle missing suspendData gracefully | Should handle missing suspendData gracefully. | pending | pending |
| `branching.ts:615` | should run the if-then branch | Should run the if-then branch. | pending | pending |
| `branching.ts:628` | should run the else branch | Should run the else branch. | pending | pending |
| `branching.ts:641` | should handle three-way branching - low path | Should handle three-way branching - low path. | pending | pending |
| `branching.ts:653` | should handle three-way branching - medium path | Should handle three-way branching - medium path. | pending | pending |
| `branching.ts:665` | should handle three-way branching - high path | Should handle three-way branching - high path. | pending | pending |
| `branching.ts:677` | should pass correct data to selected branch - true path | Should pass correct data to selected branch - true path. | pending | pending |
| `branching.ts:690` | should execute nested else and if-branch | Should execute nested else and if-branch. | pending | pending |
| `branching.ts:722` | should pass correct data to selected branch - false path | Should pass correct data to selected branch - false path. | pending | pending |
| `callbacks.ts:16` | should invoke onFinish callback when streaming completes | Should invoke onFinish callback when streaming completes. | pending | pending |
| `callbacks.ts:34` | should invoke onError callback when error occurs | Should invoke onError callback when error occurs. | pending | pending |
| `callbacks.ts:52` | should invoke onStepFinish callback after each step | Should invoke onStepFinish callback after each step. | pending | pending |
| `callbacks.ts:77` | should handle model throwing error during streaming | Should handle model throwing error during streaming. | pending | pending |
| `callbacks.ts:99` | should allow cleanup after error | Should allow cleanup after error. | pending | pending |
| `callbacks.ts:1118` | should call onFinish callback when workflow succeeds | Should call onFinish callback when workflow succeeds. | pending | pending |
| `callbacks.ts:1127` | should call onError callback when workflow fails | Should call onError callback when workflow fails. | pending | pending |
| `callbacks.ts:1136` | should pass workflow result to onFinish callback | Should pass workflow result to onFinish callback. | pending | pending |
| `callbacks.ts:1146` | should not call onError callback when workflow succeeds | Should not call onError callback when workflow succeeds. | pending | pending |
| `callbacks.ts:1158` | should call both onFinish and onError when workflow fails | Should call both onFinish and onError when workflow fails. | pending | pending |
| `callbacks.ts:1171` | should support async onFinish callback | Should support async onFinish callback. | pending | pending |
| `callbacks.ts:1180` | should support async onError callback | Should support async onError callback. | pending | pending |
| `callbacks.ts:1189` | should provide runId in onFinish callback | Should provide runId in onFinish callback. | pending | pending |
| `callbacks.ts:1200` | should provide workflowId in onFinish callback | Should provide workflowId in onFinish callback. | pending | pending |
| `callbacks.ts:1210` | should provide state in onFinish callback | Should provide state in onFinish callback. | pending | pending |
| `callbacks.ts:1221` | should provide resourceId in onFinish callback when provided | Should provide resourceId in onFinish callback when provided. | pending | pending |
| `callbacks.ts:1235` | should provide runId in onError callback | Should provide runId in onError callback. | pending | pending |
| `callbacks.ts:1246` | should provide workflowId in onError callback | Should provide workflowId in onError callback. | pending | pending |
| `callbacks.ts:1256` | should call onFinish with suspended status when workflow suspends | Should call onFinish with suspended status when workflow suspends. | pending | pending |
| `callbacks.ts:1269` | should provide getInitData function in onFinish callback | Should provide getInitData function in onFinish callback. | pending | pending |
| `callbacks.ts:1279` | should provide getInitData function in onError callback | Should provide getInitData function in onError callback. | pending | pending |
| `callbacks.ts:1289` | should provide logger in onFinish callback | Should provide logger in onFinish callback. | pending | pending |
| `callbacks.ts:1301` | should provide logger in onError callback | Should provide logger in onError callback. | pending | pending |
| `callbacks.ts:1313` | should provide requestContext in onFinish callback | Should provide requestContext in onFinish callback. | pending | pending |
| `callbacks.ts:1326` | should provide requestContext in onError callback | Should provide requestContext in onError callback. | pending | pending |
| `callbacks.ts:1339` | should provide mastra instance in onFinish callback | Should provide mastra instance in onFinish callback. | pending | pending |
| `callbacks.ts:1350` | should provide mastra instance in onError callback | Should provide mastra instance in onError callback. | pending | pending |
| `callbacks.ts:1360` | should provide resourceId in onError callback when provided | Should provide resourceId in onError callback when provided. | pending | pending |
| `callbacks.ts:1373` | should provide state in onError callback | Should provide state in onError callback. | pending | pending |
| `clone.ts:239` | should be able to clone workflows as steps | Should be able to clone workflows as steps. | pending | pending |
| `clone.ts:276` | should be able to spec out workflow result via variables | Should be able to spec out workflow result via variables. | pending | pending |
| `complex-conditions.ts:111` | should handle nested AND/OR conditions | Should handle nested AND/OR conditions. | pending | pending |
| `constructor.ts:16` | should create agent with id and name | Should create agent with id and name. | pending | pending |
| `constructor.ts:31` | should use agent id as name when name is not provided | Should use agent id as name when name is not provided. | pending | pending |
| `dependency-injection.ts:325` | should provide requestContext to step execute function | Should provide requestContext to step execute function. | pending | pending |
| `dependency-injection.ts:336` | should propagate requestContext values through workflow steps | Should propagate requestContext values through workflow steps. | pending | pending |
| `dependency-injection.ts:352` | should not show removed requestContext values in subsequent steps | Should not show removed requestContext values in subsequent steps. | pending | pending |
| `dependency-injection.ts:370` | should work with custom requestContext - bug #4442 | Should work with custom requestContext - bug #4442. | pending | pending |
| `dependency-injection.ts:389` | should inject requestContext into steps during resume | Should inject requestContext into steps during resume. | pending | pending |
| `dependency-injection.ts:409` | should preserve requestContext values set before suspension through resume | Should preserve requestContext values set before suspension through resume. | pending | pending |
| `dynamic-memory.ts:16` | should propagate memory config via prepare | Should propagate memory config via prepare. | pending | pending |
| `dynamic-memory.ts:39` | should handle thread as object with id | Should handle thread as object with id. | pending | pending |
| `dynamic-memory.ts:59` | should handle string thread format | Should handle string thread format. | pending | pending |
| `dynamic-memory.ts:77` | should return threadId and resourceId from stream | Should return threadId and resourceId from stream. | pending | pending |
| `dynamic-memory.ts:99` | should serialize readOnly flag in memory config | Should serialize readOnly flag in memory config. | pending | pending |
| `error-handling.ts:508` | should handle step execution errors | Should handle step execution errors. | pending | pending |
| `error-handling.ts:531` | should handle variable resolution errors | Should handle variable resolution errors. | pending | pending |
| `error-handling.ts:554` | should handle step execution errors within parallel branches | Should handle step execution errors within parallel branches. | pending | pending |
| `error-handling.ts:577` | should preserve custom error properties when step throws error with extra fields | Should preserve custom error properties when step throws error with extra fields. | pending | pending |
| `error-handling.ts:599` | should propagate step error to workflow-level error | Should propagate step error to workflow-level error. | pending | pending |
| `error-handling.ts:613` | should handle step execution errors within nested workflows | Should handle step execution errors within nested workflows. | pending | pending |
| `error-handling.ts:633` | should preserve error.cause chain in result.error | Should preserve error.cause chain in result.error. | pending | pending |
| `error-handling.ts:659` | should load serialized error from storage via getWorkflowRunById | Should load serialized error from storage via getWorkflowRunById. | pending | pending |
| `error-handling.ts:703` | should persist error message without stack trace in snapshot | Should persist error message without stack trace in snapshot. | pending | pending |
| `error-handling.ts:749` | should persist MastraError message without stack trace in snapshot | Should persist MastraError message without stack trace in snapshot. | pending | pending |
| `error-handling.ts:797` | should log step execution errors via the Mastra logger | Should log step execution errors via the Mastra logger. | pending | pending |
| `error-handling.ts:851` | should return empty result when mastra is not initialized | Should return empty result when mastra is not initialized. | pending | pending |
| `fga.ts:57` | forwards the stream() actor into the tool execution context | Forwards the stream() actor into the tool execution context. | pending | pending |
| `fga.ts:91` | tools see no actor when stream() is called without one | Tools see no actor when stream() is called without one. | pending | pending |
| `fga.ts:124` | a resumed segment executes with the resume-call actor, not the initial one | A resumed segment executes with the resume-call actor, not the initial one. | pending | pending |
| `fga.ts:193` | stream() rejects before the model runs when agents:execute is denied | Stream() rejects before the model runs when agents:execute is denied. | pending | pending |
| `fga.ts:213` | fails closed when FGA is configured and no identity is available | Fails closed when FGA is configured and no identity is available. | pending | pending |
| `fga.ts:230` | a trusted system actor bypasses user-membership resolution | A trusted system actor bypasses user-membership resolution. | pending | pending |
| `foreach.ts:734` | should run a single item concurrency (default) for loop | Should run a single item concurrency (default) for loop. | pending | pending |
| `foreach.ts:766` | should run a concurrent for loop | Should run a concurrent for loop. | pending | pending |
| `foreach.ts:789` | should run a partial concurrency for loop | Should run a partial concurrency for loop. | pending | pending |
| `foreach.ts:810` | should handle empty array in foreach | Should handle empty array in foreach. | pending | pending |
| `foreach.ts:827` | should chain steps before foreach and aggregate results after | Should chain steps before foreach and aggregate results after. | pending | pending |
| `foreach.ts:851` | should update state after each concurrent batch in foreach step | Should update state after each concurrent batch in foreach step. | pending | pending |
| `foreach.ts:865` | should bail foreach execution when called in a concurrent batch | Should bail foreach execution when called in a concurrent batch. | pending | pending |
| `foreach.ts:879` | should aggregate results correctly from foreach iterations | Should aggregate results correctly from foreach iterations. | pending | pending |
| `foreach.ts:908` | should emit per-iteration progress events during foreach streaming | Should emit per-iteration progress events during foreach streaming. | pending | pending |
| `foreach.ts:970` | should emit per-iteration progress events with concurrency during foreach streaming | Should emit per-iteration progress events with concurrency during foreach streaming. | pending | pending |
| `foreach.ts:1001` | should emit progress event with failed iterationStatus when a foreach iteration fails | Should emit progress event with failed iterationStatus when a foreach iteration fails. | pending | pending |
| `foreach.ts:1086` | fails the run with the error of the failing iteration | Fails the run with the error of the failing iteration. | pending | pending |
| `foreach.ts:1101` | keeps the first failure when another iteration fails after it | Keeps the first failure when another iteration fails after it. | pending | pending |
| `foreach.ts:1129` | fails a time-travel replay when a previously failed iteration fails again | Fails a time-travel replay when a previously failed iteration fails again. | pending | pending |
| `foreach.ts:1170` | should fail the run when the concurrency function throws | Should fail the run when the concurrency function throws. | pending | pending |
| `foreach.ts:1186` | should stream a failed run when the concurrency function throws | Should stream a failed run when the concurrency function throws. | pending | pending |
| `images.ts:20` | should accept raw base64 image in message content | Should accept raw base64 image in message content. | pending | pending |
| `images.ts:44` | should handle data URI format images | Should handle data URI format images. | pending | pending |
| `images.ts:69` | should accept HTTP URL images in message content | Should accept HTTP URL images in message content. | pending | pending |
| `images.ts:92` | should handle HTTPS URL images | Should handle HTTPS URL images. | pending | pending |
| `images.ts:117` | should handle multiple images in different formats | Should handle multiple images in different formats. | pending | pending |
| `images.ts:142` | should handle text and image interleaved | Should handle text and image interleaved. | pending | pending |
| `images.ts:170` | should serialize image content in workflow input | Should serialize image content in workflow input. | pending | pending |
| `images.ts:197` | should handle large base64 images | Should handle large base64 images. | pending | pending |
| `images.ts:226` | should handle images with memory configuration | Should handle images with memory configuration. | pending | pending |
| `images.ts:261` | should handle empty image content gracefully | Should handle empty image content gracefully. | pending | pending |
| `images.ts:284` | should handle message with only image (no text) | Should handle message with only image (no text). | pending | pending |
| `images.ts:304` | should handle special characters in image URLs | Should handle special characters in image URLs. | pending | pending |
| `input-processors.ts:18` | should prepare without error when inputProcessors configured | Should prepare without error when inputProcessors configured. | pending | pending |
| `input-processors.ts:45` | should stream with input processors | Should stream with input processors. | pending | pending |
| `input-processors.ts:73` | should handle empty processors array | Should handle empty processors array. | pending | pending |
| `interoperability.ts:144` | should be able to use all action types in a workflow | Should be able to use all action types in a workflow. | pending | pending |
| `interoperability.ts:167` | should execute a tool via the .tool() builder | Should execute a tool via the .tool() builder. | pending | pending |
| `interoperability.ts:180` | should chain .map() before .tool() | Should chain .map() before .tool(). | pending | pending |
| `interoperability.ts:192` | should execute a tool via .then(createStep(tool)) | Should execute a tool via .then(createStep(tool)). | pending | pending |
| `interoperability.ts:204` | should run tool and agent steps in parallel | Should run tool and agent steps in parallel. | pending | pending |
| `interoperability.ts:220` | should resolve a string-id tool from the Mastra registry at execution | Should resolve a string-id tool from the Mastra registry at execution. | pending | pending |
| `loops.ts:487` | should run an until loop | Should run an until loop. | pending | pending |
| `loops.ts:502` | should run a nested until loop | Should run a nested until loop. | pending | pending |
| `loops.ts:517` | should run a while loop | Should run a while loop. | pending | pending |
| `loops.ts:532` | should run a nested while loop | Should run a nested while loop. | pending | pending |
| `loops.ts:547` | should exit loop immediately when condition is already met | Should exit loop immediately when condition is already met. | pending | pending |
| `loops.ts:563` | should accumulate data across loop iterations | Should accumulate data across loop iterations. | pending | pending |
| `loops.ts:578` | should fail the run when the loop condition throws | Should fail the run when the loop condition throws. | pending | pending |
| `loops.ts:595` | should stream the failed loop step when the loop condition throws | Should stream the failed loop step when the loop condition throws. | pending | pending |
| `memory-metadata.ts:16` | should handle thread with metadata in prepare | Should handle thread with metadata in prepare. | pending | pending |
| `memory-metadata.ts:36` | should extract threadId from object format | Should extract threadId from object format. | pending | pending |
| `memory-metadata.ts:55` | should return correct threadId from stream with metadata | Should return correct threadId from stream with metadata. | pending | pending |
| `memory-persistence.ts:18` | should serialize savePerStep flag in workflow input state | Should serialize savePerStep flag in workflow input state. | pending | pending |
| `memory-persistence.ts:38` | should serialize observationalMemory flag in workflow input state | Should serialize observationalMemory flag in workflow input state. | pending | pending |
| `memory-persistence.ts:62` | should default persistence flags to undefined when not set | Should default persistence flags to undefined when not set. | pending | pending |
| `memory-readonly.ts:16` | should serialize readOnly: true in workflow input | Should serialize readOnly: true in workflow input. | pending | pending |
| `memory-readonly.ts:37` | should serialize readOnly: false in workflow input | Should serialize readOnly: false in workflow input. | pending | pending |
| `memory-readonly.ts:58` | should handle absent readOnly option | Should handle absent readOnly option. | pending | pending |
| `memory-readonly.ts:78` | should complete stream with readOnly option | Should complete stream with readOnly option. | pending | pending |
| `memory-requestcontext-inheritance.ts:16` | should produce independent workflowInputs for different memory configs | Should produce independent workflowInputs for different memory configs. | pending | pending |
| `memory-requestcontext-inheritance.ts:48` | should serialize different readOnly values for sequential agents | Should serialize different readOnly values for sequential agents. | pending | pending |
| `memory.ts:11` | should track threadId and resourceId in stream result | Should track threadId and resourceId in stream result. | pending | pending |
| `memory.ts:34` | should handle streaming without memory options | Should handle streaming without memory options. | pending | pending |
| `memory.ts:52` | should handle thread object with id | Should handle thread object with id. | pending | pending |
| `model-fallback-runtime.ts:17` | should fall back to second model when primary fails | Should fall back to second model when primary fails. | pending | pending |
| `model-fallback-runtime.ts:46` | should retry model before falling back | Should retry model before falling back. | pending | pending |
| `model-fallback-runtime.ts:77` | should skip disabled models in execution | Should skip disabled models in execution. | pending | pending |
| `model-fallback-runtime.ts:115` | should fall back after exhausting retries on first model | Should fall back after exhausting retries on first model. | pending | pending |
| `model-fallback-runtime.ts:148` | should invoke onError when all models are exhausted | Should invoke onError when all models are exhausted. | pending | pending |
| `model-fallback.ts:17` | should accept model list configuration | Should accept model list configuration. | pending | pending |
| `model-fallback.ts:35` | should serialize model list config in workflow input | Should serialize model list config in workflow input. | pending | pending |
| `model-fallback.ts:61` | should filter disabled models from workflow input | Should filter disabled models from workflow input. | pending | pending |
| `model-fallback.ts:83` | should generate unique IDs for models without explicit ID | Should generate unique IDs for models without explicit ID. | pending | pending |
| `model-fallback.ts:101` | should preserve maxRetries configuration | Should preserve maxRetries configuration. | pending | pending |
| `model-fallback.ts:123` | should use primary model config for modelConfig (first in list) | Should use primary model config for modelConfig (first in list). | pending | pending |
| `multiple-chains.ts:99` | should run multiple chains in parallel | Should run multiple chains in parallel. | pending | pending |
| `nested-workflows.ts:456` | continues the parent after resuming a nested child directly | Continues the parent after resuming a nested child directly. | pending | pending |
| `nested-workflows.ts:482` | should execute nested workflow as a step | Should execute nested workflow as a step. | pending | pending |
| `nested-workflows.ts:501` | should handle failing steps in nested workflows | Should handle failing steps in nested workflows. | pending | pending |
| `nested-workflows.ts:516` | should pass data between parent and nested workflow | Should pass data between parent and nested workflow. | pending | pending |
| `nested-workflows.ts:531` | should execute nested workflow with conditions | Should execute nested workflow with conditions. | pending | pending |
| `nested-workflows.ts:545` | should handle multiple levels of nesting | Should handle multiple levels of nesting. | pending | pending |
| `nested-workflows.ts:561` | should execute nested workflow with state | Should execute nested workflow with state. | pending | pending |
| `nested-workflows.ts:573` | should execute nested workflow with state being set by the nested workflow | Should execute nested workflow with state being set by the nested workflow. | pending | pending |
| `nested-workflows.ts:588` | should keep state set by a nested workflow that runs as a loop body | Should keep state set by a nested workflow that runs as a loop body. | pending | pending |
| `network.ts:91` | routes a delegation tool-call to the named sub-agent and not its siblings | Routes a delegation tool-call to the named sub-agent and not its siblings. | pending | pending |
| `network.ts:130` | feeds the sub-agent's result into the supervisor's next model turn | Feeds the sub-agent's result into the supervisor's next model turn. | pending | pending |
| `network.ts:154` | invokes onDelegationStart with the delegation prompt | Invokes onDelegationStart with the delegation prompt. | pending | pending |
| `network.ts:183` | invokes onDelegationComplete with the sub-agent result | Invokes onDelegationComplete with the sub-agent result. | pending | pending |
| `network.ts:212` | derives sub-agent memory identity from the caller (issue #23903) | Derives sub-agent memory identity from the caller (issue #23903). | pending | pending |
| `network.ts:244` | applies onDelegationStart request-context mutations to the delegated run | Applies onDelegationStart request-context mutations to the delegated run. | pending | pending |
| `network.ts:281` | bail() from onDelegationComplete stops the loop in the same iteration | Bail() from onDelegationComplete stops the loop in the same iteration. | pending | pending |
| `network.ts:323` | surfaces a sub-agent failure to the supervisor without killing the run | Surfaces a sub-agent failure to the supervisor without killing the run. | pending | pending |
| `observe.ts:16` | should have observe method available | Should have observe method available. | pending | pending |
| `observe.ts:29` | should return stream result from observe | Should return stream result from observe. | pending | pending |
| `observe.ts:52` | should support offset for efficient resume | Should support offset for efficient resume. | pending | pending |
| `observe.ts:74` | should support onChunk callback | Should support onChunk callback. | pending | pending |
| `observe.ts:100` | should support onFinish callback | Should support onFinish callback. | pending | pending |
| `observe.ts:124` | should support onError callback | Should support onError callback. | pending | pending |
| `per-step.ts:554` | should execute only first step when perStep is true | Should execute only first step when perStep is true. | pending | pending |
| `per-step.ts:572` | should execute only one step in parallel workflow when perStep is true | Should execute only one step in parallel workflow when perStep is true. | pending | pending |
| `per-step.ts:597` | should execute only check step in conditional when perStep is true | Should execute only check step in conditional when perStep is true. | pending | pending |
| `per-step.ts:620` | should execute only outer step in nested workflow when perStep is true | Should execute only outer step in nested workflow when perStep is true. | pending | pending |
| `per-step.ts:643` | should continue execution step by step with multiple perStep calls | Should continue execution step by step with multiple perStep calls. | pending | pending |
| `per-step.ts:660` | should pause after a step that succeeded on its retry | Should pause after a step that succeeded on its retry. | pending | pending |
| `per-step.ts:672` | should pause after a loop once all its iterations ran | Should pause after a loop once all its iterations ran. | pending | pending |
| `per-step.ts:684` | should pause a per-step run over a conditional with no matching branch | Should pause a per-step run over a conditional with no matching branch. | pending | pending |
| `per-step.ts:702` | should pause after a nested workflow whose step bails | Should pause after a nested workflow whose step bails. | pending | pending |
| `per-step.ts:728` | should end canceled when a step aborts the run | Should end canceled when a step aborts the run. | pending | pending |
| `per-step.ts:751` | Table-driven: one row per table entry (titles at per-step.ts:743 and 746) | Should end with success when a step bails; should end with success when a step bails on its retry. | pending | pending |
| `prepare.ts:15` | should prepare workflow input without starting execution | Should prepare workflow input without starting execution. | pending | pending |
| `prepare.ts:38` | should accept string messages | Should accept string messages. | pending | pending |
| `prepare.ts:53` | should accept array of string messages | Should accept array of string messages. | pending | pending |
| `prepare.ts:68` | should accept message objects | Should accept message objects. | pending | pending |
| `prepare.ts:87` | should serialize tool metadata correctly | Should serialize tool metadata correctly. | pending | pending |
| `prepare.ts:117` | should handle memory options | Should handle memory options. | pending | pending |
| `prepare.ts:140` | should handle multiple tools | Should handle multiple tools. | pending | pending |
| `processor-pipeline.ts:19` | should run processInput during preparation | Should run processInput during preparation. | pending | pending |
| `processor-pipeline.ts:47` | should carry output processors in the registry entry when configured | Should carry output processors in the registry entry when configured. | pending | pending |
| `processor-pipeline.ts:75` | should carry error processors in the registry entry | Should carry error processors in the registry entry. | pending | pending |
| `processor-pipeline.ts:107` | should set hasErrorProcessors flag in workflow input | Should set hasErrorProcessors flag in workflow input. | pending | pending |
| `processor-pipeline.ts:133` | should handle both input and output processors | Should handle both input and output processors. | pending | pending |
| `pubsub.ts:14` | should emit events to the correct topic | Should emit events to the correct topic. | pending | pending |
| `pubsub.ts:38` | should handle multiple event types | Should handle multiple event types. | pending | pending |
| `pubsub.ts:76` | should emit events to the correct topic based on runId | Should emit events to the correct topic based on runId. | pending | pending |
| `pubsub.ts:111` | should isolate events between different runs | Should isolate events between different runs. | pending | pending |
| `pubsub.ts:151` | emitChunkEvent should publish chunk events | EmitChunkEvent should publish chunk events. | pending | pending |
| `pubsub.ts:168` | emitErrorEvent should publish error events | EmitErrorEvent should publish error events. | pending | pending |
| `pubsub.ts:190` | emitSuspendedEvent should publish suspended events | EmitSuspendedEvent should publish suspended events. | pending | pending |
| `reasoning-memory.ts:17` | should complete stream with reasoning-capable model | Should complete stream with reasoning-capable model. | pending | pending |
| `reasoning-memory.ts:33` | should serialize memory config with reasoning model | Should serialize memory config with reasoning model. | pending | pending |
| `reasoning-memory.ts:56` | should handle reasoning model without memory | Should handle reasoning model without memory. | pending | pending |
| `reasoning.ts:16` | should accept model that supports reasoning | Should accept model that supports reasoning. | pending | pending |
| `reasoning.ts:32` | should work with model that returns reasoning tokens in usage | Should work with model that returns reasoning tokens in usage. | pending | pending |
| `reasoning.ts:49` | should stream reasoning-capable responses | Should stream reasoning-capable responses. | pending | pending |
| `reasoning.ts:65` | should handle interleaved text chunks | Should handle interleaved text chunks. | pending | pending |
| `reasoning.ts:88` | should serialize workflow input for reasoning models | Should serialize workflow input for reasoning models. | pending | pending |
| `reasoning.ts:108` | should preserve model configuration through preparation | Should preserve model configuration through preparation. | pending | pending |
| `reasoning.ts:129` | should handle reasoning models with memory configuration | Should handle reasoning models with memory configuration. | pending | pending |
| `reasoning.ts:155` | should handle empty reasoning response | Should handle empty reasoning response. | pending | pending |
| `reasoning.ts:170` | should handle very long reasoning content | Should handle very long reasoning content. | pending | pending |
| `reasoning.ts:189` | should handle reasoning model with prepare | Should handle reasoning model with prepare. | pending | pending |
| `reasoning.ts:207` | should stream with V3-style model | Should stream with V3-style model. | pending | pending |
| `recovery.ts:184` | discovers a run orphaned by a crashed host and re-drives it to a terminal state | Discovers a run orphaned by a crashed host and re-drives it to a terminal state. | pending | pending |
| `recovery.ts:242` | recover(runId) resumes the in-flight LLM step and streams the completion | Recover(runId) resumes the in-flight LLM step and streams the completion. | pending | pending |
| `recovery.ts:297` | processor data chunks persisted before the crash survive recovery (#19375) | Processor data chunks persisted before the crash survive recovery (#19375). | pending | pending |
| `request-context-schema.ts:31` | should pass validation when requestContext matches schema | Should pass validation when requestContext matches schema. | pending | pending |
| `request-context-schema.ts:54` | should throw validation error when requestContext is missing required fields | Should throw validation error when requestContext is missing required fields. | pending | pending |
| `request-context-schema.ts:72` | should throw validation error when requestContext has invalid field types | Should throw validation error when requestContext has invalid field types. | pending | pending |
| `request-context-schema.ts:90` | should include agent ID in error message | Should include agent ID in error message. | pending | pending |
| `request-context.ts:25` | should accept requestContext option in prepare | Should accept requestContext option in prepare. | pending | pending |
| `request-context.ts:45` | should accept requestContext option in stream | Should accept requestContext option in stream. | pending | pending |
| `request-context.ts:68` | should use mastra__resourceId and mastra__threadId from RequestContext | Should use mastra  resourceId and mastra  threadId from RequestContext. | pending | pending |
| `request-context.ts:89` | should handle RequestContext with memory options | Should handle RequestContext with memory options. | pending | pending |
| `request-context.ts:117` | should pass requestContext to tool execute | Should pass requestContext to tool execute. | pending | pending |
| `request-context.ts:151` | should snapshot caller entries but never the framework-managed auth token | Should snapshot caller entries but never the framework-managed auth token. | pending | pending |
| `request-context.ts:186` | should handle empty RequestContext | Should handle empty RequestContext. | pending | pending |
| `request-context.ts:205` | should handle RequestContext with complex values | Should handle RequestContext with complex values. | pending | pending |
| `request-context.ts:232` | should handle undefined requestContext | Should handle undefined requestContext. | pending | pending |
| `request-context.ts:247` | should handle RequestContext with special characters in keys | Should handle RequestContext with special characters in keys. | pending | pending |
| `restart.ts:448` | should throw error when restarting workflow that was never started | Should throw error when restarting workflow that was never started. | pending | pending |
| `restart.ts:461` | should restart a completed workflow execution | Should restart a completed workflow execution. | pending | pending |
| `restart.ts:513` | should restart workflow with multiple steps | Should restart workflow with multiple steps. | pending | pending |
| `restart.ts:573` | should restart a failed workflow and succeed on retry | Should restart a failed workflow and succeed on retry. | pending | pending |
| `restart.ts:626` | should restart a workflow execution that was previously active and has nested workflows | Should restart a workflow execution that was previously active and has nested workflows. | pending | pending |
| `restart.ts:754` | should successfully suspend and resume a restarted workflow execution | Should successfully suspend and resume a restarted workflow execution. | pending | pending |
| `restart.ts:883` | should restart workflow with parallel steps | Should restart workflow with parallel steps. | pending | pending |
| `retry.ts:213` | should retry a step default 0 times | Should retry a step default 0 times. | pending | pending |
| `retry.ts:230` | should retry a step with a custom retry config | Should retry a step with a custom retry config. | pending | pending |
| `retry.ts:247` | should retry a step with step retries option, overriding the workflow retry config | Should retry a step with step retries option, overriding the workflow retry config. | pending | pending |
| `retry.ts:264` | should finish a resumed step whose first resumed attempt fails, using the same resume data | Should finish a resumed step whose first resumed attempt fails, using the same resume data. | pending | pending |
| `run-count.ts:137` | retryCount should exist and equal zero for the first run | RetryCount should exist and equal zero for the first run. | pending | pending |
| `run-count.ts:150` | multiple steps should have different run counts in loops | Multiple steps should have different run counts in loops. | pending | pending |
| `run-count.ts:162` | a loop body that fails once in a later iteration still gets its retry | A loop body that fails once in a later iteration still gets its retry. | pending | pending |
| `save-and-errors.ts:16` | should complete stream with normal model | Should complete stream with normal model. | pending | pending |
| `save-and-errors.ts:32` | should prepare successfully even with error model | Should prepare successfully even with error model. | pending | pending |
| `save-and-errors.ts:48` | should handle error model via stream without crashing | Should handle error model via stream without crashing. | pending | pending |
| `schema-validation.ts:438` | should throw error if trigger data is invalid | Should throw error if trigger data is invalid. | pending | pending |
| `schema-validation.ts:454` | should use default value from inputSchema | Should use default value from inputSchema. | pending | pending |
| `schema-validation.ts:469` | should throw error if inputData is invalid | Should throw error if inputData is invalid. | pending | pending |
| `schema-validation.ts:484` | should use default value from inputSchema for step input | Should use default value from inputSchema for step input. | pending | pending |
| `schema-validation.ts:495` | should allow a steps input schema to be a subset of the previous step output schema | Should allow a steps input schema to be a subset of the previous step output schema. | pending | pending |
| `schema-validation.ts:507` | should properly validate input schema when .map is used after .foreach - bug #11313 | Should properly validate input schema when .map is used after .foreach - bug #11313. | pending | pending |
| `schema-validation.ts:530` | should throw error if inputData is invalid in workflow with .map() | Should throw error if inputData is invalid in workflow with .map(). | pending | pending |
| `schema-validation.ts:544` | should throw error if inputData is invalid in nested workflows | Should throw error if inputData is invalid in nested workflows. | pending | pending |
| `schema-validation.ts:557` | should preserve ZodError as cause when input validation fails | Should preserve ZodError as cause when input validation fails. | pending | pending |
| `schema-validation.ts:574` | should throw error if waitForEvent is used | Should throw error if waitForEvent is used. | pending | pending |
| `schema-validation.ts:609` | applies a top-level object default when inputData is omitted | Applies a top-level object default when inputData is omitted. | pending | pending |
| `schema-validation.ts:634` | uses an explicit value over the inputSchema default | Uses an explicit value over the inputSchema default. | pending | pending |
| `schema-validation.ts:645` | applies a scalar inputSchema default when inputData is omitted | Applies a scalar inputSchema default when inputData is omitted. | pending | pending |
| `schema-validation.ts:656` | accepts explicit null for a nullable inputSchema | Accepts explicit null for a nullable inputSchema. | pending | pending |
| `schema-validation.ts:667` | passes omitted inputData to the first step as undefined when validateInputs is off | Passes omitted inputData to the first step as undefined when validateInputs is off. | pending | pending |
| `schema-validation.ts:679` | still rejects omitted inputData when the inputSchema has no default | Still rejects omitted inputData when the inputSchema has no default. | pending | pending |
| `scorers.ts:18` | should serialize scorer config in workflow input | Should serialize scorer config in workflow input. | pending | pending |
| `scorers.ts:47` | should handle returnScorerData option | Should handle returnScorerData option. | pending | pending |
| `scorers.ts:69` | should produce undefined scorers when none configured | Should produce undefined scorers when none configured. | pending | pending |
| `scorers.ts:90` | should allow override scorers in stream options | Should allow override scorers in stream options. | pending | pending |
| `simple-conditions.ts:341` | should follow conditional chains | Should follow conditional chains. | pending | pending |
| `simple-conditions.ts:356` | should follow conditional chains with state | Should follow conditional chains with state. | pending | pending |
| `simple-conditions.ts:371` | should handle failing dependencies | Should handle failing dependencies. | pending | pending |
| `simple-conditions.ts:396` | should support simple string conditions | Should support simple string conditions. | pending | pending |
| `simple-conditions.ts:420` | should support custom condition functions | Should support custom condition functions. | pending | pending |
| `skills-with-custom-processors.ts:18` | should preserve workspace in registry with skills configured | Should preserve workspace in registry with skills configured. | pending | pending |
| `skills-with-custom-processors.ts:46` | should preserve workspace alongside input processors | Should preserve workspace alongside input processors. | pending | pending |
| `stopwhen.ts:17` | should accept stopWhen callback in stream options | Should accept stopWhen callback in stream options. | pending | pending |
| `stopwhen.ts:48` | should handle prepare options with maxSteps | Should handle prepare options with maxSteps. | pending | pending |
| `stopwhen.ts:68` | should handle stopWhen with tool execution | Should handle stopWhen with tool execution. | pending | pending |
| `stopwhen.ts:101` | should combine stopWhen with maxSteps option | Should combine stopWhen with maxSteps option. | pending | pending |
| `stopwhen.ts:122` | should handle stopWhen returning true immediately | Should handle stopWhen returning true immediately. | pending | pending |
| `stopwhen.ts:144` | should handle workflow input without stopWhen (non-serializable) | Should handle workflow input without stopWhen (non-serializable). | pending | pending |
| `stopwhen.ts:168` | should handle stopWhen with empty steps array | Should handle stopWhen with empty steps array. | pending | pending |
| `stopwhen.ts:193` | should accept stopWhen callback in stream options | Should accept stopWhen callback in stream options. | pending | pending |
| `stopwhen.ts:213` | should handle async stopWhen callback | Should handle async stopWhen callback. | pending | pending |
| `storage.ts:340` | should get workflow runs from storage | Should get workflow runs from storage. | pending | pending |
| `storage.ts:367` | should get and delete workflow run by id from storage | Should get and delete workflow run by id from storage. | pending | pending |
| `storage.ts:391` | should return the same parallel result from execute and from storage | Should return the same parallel result from execute and from storage. | pending | pending |
| `storage.ts:407` | should persist resourceId when creating workflow runs | Should persist resourceId when creating workflow runs. | pending | pending |
| `storage.ts:428` | should preserve resourceId when resuming a suspended workflow | Should preserve resourceId when resuming a suspended workflow. | pending | pending |
| `storage.ts:462` | should pass resourceId in every run write during loop execution | Should pass resourceId in every run write during loop execution. | pending | pending |
| `storage.ts:494` | should return only requested fields when fields option is specified | Should return only requested fields when fields option is specified. | pending | pending |
| `storage.ts:528` | should exclude nested workflow steps when withNestedWorkflows is false | Should exclude nested workflow steps when withNestedWorkflows is false. | pending | pending |
| `storage.ts:556` | should use shouldPersistSnapshot option | Should use shouldPersistSnapshot option. | pending | pending |
| `stream-id.ts:16` | should return a runId from stream | Should return a runId from stream. | pending | pending |
| `stream-id.ts:34` | should generate messageId in workflow input | Should generate messageId in workflow input. | pending | pending |
| `stream-id.ts:50` | should generate unique runIds across agents | Should generate unique runIds across agents. | pending | pending |
| `stream-until-idle.ts:39` | falls through to a plain stream when no bg manager or memory is configured | Falls through to a plain stream when no bg manager or memory is configured. | pending | pending |
| `stream-until-idle.ts:58` | closes after the initial turn when no background tasks were dispatched | Closes after the initial turn when no background tasks were dispatched. | pending | pending |
| `stream-until-idle.ts:81` | returns a MastraModelOutput-shaped result (text, consumeStream, fullStream) | Returns a MastraModelOutput-shaped result (text, consumeStream, fullStream). | pending | pending |
| `stream.ts:14` | should stream text response and invoke onChunk callback | Should stream text response and invoke onChunk callback. | pending | pending |
| `stream.ts:41` | should stream multiple text chunks | Should stream multiple text chunks. | pending | pending |
| `stream.ts:63` | should return runId and allow cleanup | Should return runId and allow cleanup. | pending | pending |
| `stream.ts:86` | should create fully serializable workflow input | Should create fully serializable workflow input. | pending | pending |
| `stream.ts:111` | should serialize execution options | Should serialize execution options. | pending | pending |
| `streaming.ts:670` | should execute workflow that could be streamed | Should execute workflow that could be streamed. | pending | pending |
| `streaming.ts:686` | should track step execution order in workflow result | Should track step execution order in workflow result. | pending | pending |
| `streaming.ts:700` | should execute workflow with state that could be streamed | Should execute workflow with state that could be streamed. | pending | pending |
| `streaming.ts:718` | should execute workflow with parallel steps that could be streamed | Should execute workflow with parallel steps that could be streamed. | pending | pending |
| `streaming.ts:739` | should execute workflow that suspends (streamable without closing) | Should execute workflow that suspends (streamable without closing). | pending | pending |
| `streaming.ts:760` | should produce correct streamLegacy events | Should produce correct streamLegacy events. | pending | pending |
| `streaming.ts:793` | should generate stream with detailed event structure (streamLegacy) | Should generate stream with detailed event structure (streamLegacy). | pending | pending |
| `streaming.ts:884` | should produce correct stream() events | Should produce correct stream() events. | pending | pending |
| `streaming.ts:909` | should handle streaming suspend and resume flow | Should handle streaming suspend and resume flow. | pending | pending |
| `streaming.ts:962` | should handle basic suspend and resume flow (streamLegacy) | Should handle basic suspend and resume flow (streamLegacy). | pending | pending |
| `streaming.ts:1017` | should handle custom event emission using writer | Should handle custom event emission using writer. | pending | pending |
| `streaming.ts:1054` | should preserve error details in streaming workflow | Should preserve error details in streaming workflow. | pending | pending |
| `streaming.ts:1083` | should be able to use an agent as a step with detailed events (streamLegacy) | Should be able to use an agent as a step with detailed events (streamLegacy). | pending | pending |
| `streaming.ts:1103` | should be able to use an agent as a step with detailed events (streamLegacy) | Should be able to use an agent as a step with detailed events (streamLegacy). | pending | pending |
| `streaming.ts:1440` | should be able to use an agent as a step (stream) | Should be able to use an agent as a step (stream). | pending | pending |
| `streaming.ts:1486` | should pass agentOptions when wrapping agent with createStep | Should pass agentOptions when wrapping agent with createStep. | pending | pending |
| `streaming.ts:1515` | should pass agentOptions with callbacks when wrapping agent with createStep | Should pass agentOptions with callbacks when wrapping agent with createStep. | pending | pending |
| `streaming.ts:1598` | should be able to use an agent as a step with detailed events (stream vNext) | Should be able to use an agent as a step with detailed events (stream vNext). | pending | pending |
| `streaming.ts:1735` | should be able to use an agent as a step (non-streaming) | Should be able to use an agent as a step (non-streaming). | pending | pending |
| `streaming.ts:1866` | should be able to use an agent as a step via mastra instance | Should be able to use an agent as a step via mastra instance. | pending | pending |
| `streaming.ts:1993` | should bubble up tripwire from agent input processor to workflow result | Should bubble up tripwire from agent input processor to workflow result. | pending | pending |
| `streaming.ts:2080` | should return tripwire status when streaming agent in workflow | Should return tripwire status when streaming agent in workflow. | pending | pending |
| `streaming.ts:2177` | should handle tripwire from output stream processor in agent within workflow | Should handle tripwire from output stream processor in agent within workflow. | pending | pending |
| `streaming.ts:2263` | should pass structured output from agent step to next step with correct types | Should pass structured output from agent step to next step with correct types. | pending | pending |
| `structured-output.ts:16` | should support ZodSchema structured output type | Should support ZodSchema structured output type. | pending | pending |
| `structured-output.ts:51` | should handle array schemas wrapped in elements | Should handle array schemas wrapped in elements. | pending | pending |
| `structured-output.ts:85` | should support JSONSchema7 structured output type | Should support JSONSchema7 structured output type. | pending | pending |
| `structured-output.ts:130` | should stream structured output correctly in chunks | Should stream structured output correctly in chunks. | pending | pending |
| `structured-output.ts:160` | should handle complex nested object schemas in stream | Should handle complex nested object schemas in stream. | pending | pending |
| `structured-output.ts:212` | should handle empty object schemas | Should handle empty object schemas. | pending | pending |
| `structured-output.ts:231` | should handle schemas with optional fields | Should handle schemas with optional fields. | pending | pending |
| `structured-output.ts:254` | should handle schemas with union types | Should handle schemas with union types. | pending | pending |
| `structured-output.ts:285` | should include structuredOutput schema info in workflow input serialization | Should include structuredOutput schema info in workflow input serialization. | pending | pending |
| `structured-output.ts:315` | should properly serialize complex schemas with descriptions | Should properly serialize complex schemas with descriptions. | pending | pending |
| `suspend-resume.ts:3001` | should return the correct runId | Should return the correct runId. | pending | pending |
| `suspend-resume.ts:3010` | should suspend workflow when suspend is called | Should suspend workflow when suspend is called. | pending | pending |
| `suspend-resume.ts:3028` | should handle suspend with empty payload | Should handle suspend with empty payload. | pending | pending |
| `suspend-resume.ts:3039` | should suspend with typed payload and suspendSchema | Should suspend with typed payload and suspendSchema. | pending | pending |
| `suspend-resume.ts:3056` | should not execute steps after suspended step | Should not execute steps after suspended step. | pending | pending |
| `suspend-resume.ts:3079` | should handle suspend in conditional branch | Should handle suspend in conditional branch. | pending | pending |
| `suspend-resume.ts:3101` | should suspend workflow with state modifications | Should suspend workflow with state modifications. | pending | pending |
| `suspend-resume.ts:3122` | should remain suspended when one of parallel steps suspends | Should remain suspended when one of parallel steps suspends. | pending | pending |
| `suspend-resume.ts:3145` | should complete parallel workflow when no steps suspend | Should complete parallel workflow when no steps suspend. | pending | pending |
| `suspend-resume.ts:3166` | should propagate suspend from nested workflow | Should propagate suspend from nested workflow. | pending | pending |
| `suspend-resume.ts:3189` | should handle basic suspend and resume flow | Should handle basic suspend and resume flow. | pending | pending |
| `suspend-resume.ts:3221` | should keep a run resumable when it suspends again and release it after completion | Should keep a run resumable when it suspends again and release it after completion. | pending | pending |
| `suspend-resume.ts:3254` | should handle suspend and resume using resumeLabel | Should handle suspend and resume using resumeLabel. | pending | pending |
| `suspend-resume.ts:3287` | should preserve state across suspend and resume cycles | Should preserve state across suspend and resume cycles. | pending | pending |
| `suspend-resume.ts:3335` | should handle multiple suspend/resume cycles in parallel workflow | Should handle multiple suspend/resume cycles in parallel workflow. | pending | pending |
| `suspend-resume.ts:3372` | should throw error when multiple steps are suspended and no step specified | Should throw error when multiple steps are suspended and no step specified. | pending | pending |
| `suspend-resume.ts:3413` | should support both explicit step resume and auto-resume | Should support both explicit step resume and auto-resume. | pending | pending |
| `suspend-resume.ts:3459` | should maintain correct step status after resuming in branching workflows | Should maintain correct step status after resuming in branching workflows. | pending | pending |
| `suspend-resume.ts:3517` | should handle basic suspend and resume in a dountil workflow | Should handle basic suspend and resume in a dountil workflow. | pending | pending |
| `suspend-resume.ts:3561` | should have access to the correct input value when resuming in a loop | Should have access to the correct input value when resuming in a loop. | pending | pending |
| `suspend-resume.ts:3599` | should have access to the correct inputValue when resuming a step preceded by a .map step | Should have access to the correct inputValue when resuming a step preceded by a .map step. | pending | pending |
| `suspend-resume.ts:3657` | should suspend and resume in foreach loop | Should suspend and resume in foreach loop. | pending | pending |
| `suspend-resume.ts:3699` | should suspend and resume when running concurrent foreach | Should suspend and resume when running concurrent foreach. | pending | pending |
| `suspend-resume.ts:3730` | should suspend and resume with forEachIndex | Should suspend and resume with forEachIndex. | pending | pending |
| `suspend-resume.ts:3778` | should suspend and resume provided label when running all items concurrency for loop | Should suspend and resume provided label when running all items concurrency for loop. | pending | pending |
| `suspend-resume.ts:3826` | should suspend and resume when running a partial item concurrency for loop | Should suspend and resume when running a partial item concurrency for loop. | pending | pending |
| `suspend-resume.ts:3866` | should suspend and resume provided index when running a partial item concurrency for loop | Should suspend and resume provided index when running a partial item concurrency for loop. | pending | pending |
| `suspend-resume.ts:3932` | should give each foreach item its own suspend data when the items are resumed one by one | Should give each foreach item its own suspend data when the items are resumed one by one. | pending | pending |
| `suspend-resume.ts:3958` | should give each foreach item its own suspend data when all items are resumed at once | Should give each foreach item its own suspend data when all items are resumed at once. | pending | pending |
| `suspend-resume.ts:3978` | should give each suspended foreach item its own suspend data when all items are resumed before every item ran | Should give each suspended foreach item its own suspend data when all items are resumed before every item ran. | pending | pending |
| `suspend-resume.ts:3999` | should give a foreach item started after a resume no suspend data | Should give a foreach item started after a resume no suspend data. | pending | pending |
| `suspend-resume.ts:4019` | should be able to resume suspended nested workflow step | Should be able to resume suspended nested workflow step. | pending | pending |
| `suspend-resume.ts:4063` | should be able to resume suspended nested workflow step with label | Should be able to resume suspended nested workflow step with label. | pending | pending |
| `suspend-resume.ts:4108` | should handle consecutive nested workflows with suspend/resume | Should handle consecutive nested workflows with suspend/resume. | pending | pending |
| `suspend-resume.ts:4166` | should remain suspended when only one of multiple parallel suspended steps is resumed - #6418 | Should remain suspended when only one of multiple parallel suspended steps is resumed - #6418. | pending | pending |
| `suspend-resume.ts:4210` | should work with requestContext - bug #4442 | Should work with requestContext - bug #4442. | pending | pending |
| `suspend-resume.ts:4235` | should maintain correct step status after resuming in branching workflows - #6419 | Should maintain correct step status after resuming in branching workflows - #6419. | pending | pending |
| `suspend-resume.ts:4291` | should have access to the correct input value when resuming in a loop - bug #6669 | Should have access to the correct input value when resuming in a loop - bug #6669. | pending | pending |
| `suspend-resume.ts:4331` | should handle basic suspend and resume in nested dountil workflow - bug #5650 | Should handle basic suspend and resume in nested dountil workflow - bug #5650. | pending | pending |
| `suspend-resume.ts:4362` | should auto-resume without specifying step parameter when only one step is suspended | Should auto-resume without specifying step parameter when only one step is suspended. | pending | pending |
| `suspend-resume.ts:4387` | should use resumeSchema defaults when resuming with empty data | Should use resumeSchema defaults when resuming with empty data. | pending | pending |
| `suspend-resume.ts:4414` | should handle consecutive parallel chains with merged outputs | Should handle consecutive parallel chains with merged outputs. | pending | pending |
| `suspend-resume.ts:4434` | should throw error when resuming a non-suspended workflow | Should throw error when resuming a non-suspended workflow. | pending | pending |
| `suspend-resume.ts:4462` | should throw error when resuming with invalid data then succeed with valid data | Should throw error when resuming with invalid data then succeed with valid data. | pending | pending |
| `suspend-resume.ts:4503` | should throw error when you try to resume a workflow step that is not suspended | Should throw error when you try to resume a workflow step that is not suspended. | pending | pending |
| `suspend-resume.ts:4544` | should be able to suspend nested workflow step | Should be able to suspend nested workflow step. | pending | pending |
| `suspend-resume.ts:4584` | should be able to resume suspended nested workflow step with only nested workflow step provided | Should be able to resume suspended nested workflow step with only nested workflow step provided. | pending | pending |
| `suspend-resume.ts:4623` | should preserve request context in nested workflows after suspend/resume | Should preserve request context in nested workflows after suspend/resume. | pending | pending |
| `suspend-resume.ts:4650` | should be able to suspend nested workflow step in a nested workflow step | Should be able to suspend nested workflow step in a nested workflow step. | pending | pending |
| `suspend-resume.ts:4699` | should not execute incorrect branches after resuming from suspended nested workflow | Should not execute incorrect branches after resuming from suspended nested workflow. | pending | pending |
| `suspend-resume.ts:4762` | should pass correct inputData to branch condition when resuming after map | Should pass correct inputData to branch condition when resuming after map. | pending | pending |
| `suspend-resume.ts:4799` | should provide access to suspendData in workflow step on resume | Should provide access to suspendData in workflow step on resume. | pending | pending |
| `suspend-resume.ts:4826` | should not duplicate step IDs in stepExecutionPath after suspend/resume | Should not duplicate step IDs in stepExecutionPath after suspend/resume. | pending | pending |
| `time-travel.ts:1555` | should execute a sleep step | Should execute a sleep step. | pending | pending |
| `time-travel.ts:1577` | should execute a sleep step with fn parameter | Should execute a sleep step with fn parameter. | pending | pending |
| `time-travel.ts:1594` | should handle sleep in conditional branch | Should handle sleep in conditional branch. | pending | pending |
| `time-travel.ts:1614` | should preserve step results across sleep | Should preserve step results across sleep. | pending | pending |
| `time-travel.ts:1634` | should execute a sleepUntil step | Should execute a sleepUntil step. | pending | pending |
| `time-travel.ts:1656` | should execute a sleepUntil step with fn parameter | Should execute a sleepUntil step with fn parameter. | pending | pending |
| `time-travel.ts:1674` | should timeTravel a workflow execution | Should timeTravel a workflow execution. | pending | pending |
| `time-travel.ts:1702` | should timeTravel workflow execution for workflow with parallel steps | Should timeTravel workflow execution for workflow with parallel steps. | pending | pending |
| `time-travel.ts:1740` | should timeTravel a workflow execution and run only one step when perStep is true | Should timeTravel a workflow execution and run only one step when perStep is true. | pending | pending |
| `time-travel.ts:1777` | should timeTravel a workflow execution that was previously ran | Should timeTravel a workflow execution that was previously ran. | pending | pending |
| `time-travel.ts:1816` | should timeTravel a workflow execution that has nested workflows | Should timeTravel a workflow execution that has nested workflows. | pending | pending |
| `time-travel.ts:1848` | should successfully suspend and resume a timeTravelled workflow execution | Should successfully suspend and resume a timeTravelled workflow execution. | pending | pending |
| `time-travel.ts:1876` | should timeTravel to step in conditional chains | Should timeTravel to step in conditional chains. | pending | pending |
| `time-travel.ts:1908` | should timeTravel workflow execution for a do-until workflow | Should timeTravel workflow execution for a do-until workflow. | pending | pending |
| `time-travel.ts:1938` | should continue a %s loop (%s) iterationCount when time travelling to a failed iteration | Should continue a %s loop (%s) iterationCount when time travelling to a failed iteration. | pending | pending |
| `time-travel.ts:1962` | should continue a %s loop (%s) iterationCount when time travelling to a suspended iteration with resumeData | Should continue a %s loop (%s) iterationCount when time travelling to a suspended iteration with resumeData. | pending | pending |
| `time-travel.ts:1986` | should continue a %s loop iterationCount when time travelling into a failed nested workflow iteration | Should continue a %s loop iterationCount when time travelling into a failed nested workflow iteration. | pending | pending |
| `time-travel.ts:2008` | should feed a %s loop the caller-supplied previous step output when time travelling to a failed iteration | Should feed a %s loop the caller-supplied previous step output when time travelling to a failed iteration. | pending | pending |
| `time-travel.ts:2039` | should replay a whole %s loop when time travelling to the body of a completed loop | Should replay a whole %s loop when time travelling to the body of a completed loop. | pending | pending |
| `time-travel.ts:2060` | should replay a whole %s loop when time travelling to a step before a suspended loop | Should replay a whole %s loop when time travelling to a step before a suspended loop. | pending | pending |
| `time-travel.ts:2080` | should reject a caller-supplied loop iterationCount of %s | Should reject a caller-supplied loop iterationCount of %s. | pending | pending |
| `time-travel.ts:2109` | should timeTravel previously ran workflow with perStep | Should timeTravel previously ran workflow with perStep. | pending | pending |
| `time-travel.ts:2147` | should timeTravel parallel steps with perStep | Should timeTravel parallel steps with perStep. | pending | pending |
| `time-travel.ts:2185` | should timeTravel conditional chains with perStep | Should timeTravel conditional chains with perStep. | pending | pending |
| `time-travel.ts:2219` | should throw error if trying to timetravel to a non-existent step | Should throw error if trying to timetravel to a non-existent step. | pending | pending |
| `time-travel.ts:2246` | should throw error if trying to timetravel a workflow execution that is still running | Should throw error if trying to timetravel a workflow execution that is still running. | pending | pending |
| `time-travel.ts:2310` | should throw error if validateInputs is true and trying to timetravel with invalid inputData | Should throw error if validateInputs is true and trying to timetravel with invalid inputData. | pending | pending |
| `time-travel.ts:2330` | should timetravel a suspended workflow execution | Should timetravel a suspended workflow execution. | pending | pending |
| `time-travel.ts:2370` | replays explicit null input under a nullable inputSchema | Replays explicit null input under a nullable inputSchema. | pending | pending |
| `time-travel.ts:2385` | replays omitted input under an optional inputSchema | Replays omitted input under an optional inputSchema. | pending | pending |
| `time-travel.ts:2399` | uses new inputData passed to time travel over the stored null input | Uses new inputData passed to time travel over the stored null input. | pending | pending |
| `time-travel.ts:2414` | uses an explicit null inputData passed to time travel over a stored value | Uses an explicit null inputData passed to time travel over a stored value. | pending | pending |
| `time-travel.ts:2429` | keeps the parent input when inputData \$override targets a nested first step | Keeps the parent input when inputData \$override targets a nested first step. | pending | pending |
| `time-travel.ts:2451` | replays a failed step with the state the earlier steps set when the retry \$retry (#30022) | Replays a failed step with the state the earlier steps set when the retry \$retry (#30022). | pending | pending |
| `time-travel.ts:2476` | replays a failed step with the state the earlier steps set when the retry \$retry (#30022) | Replays a failed step with the state the earlier steps set when the retry \$retry (#30022). | pending | pending |
| `time-travel.ts:2519` | replays a failed step with an explicit initialState when one is passed (#30022) | Replays a failed step with an explicit initialState when one is passed (#30022). | pending | pending |
| `time-travel.ts:2547` | replays a failed nested step with the state the parent steps set (#30022) | Replays a failed nested step with the state the parent steps set (#30022). | pending | pending |
| `time-travel.ts:2600` | should deliver \${label} to the suspended step when time traveling from \${step} | Should deliver \${label} to the suspended step when time traveling from \${step}. | pending | pending |
| `time-travel.ts:2615` | should leave the step suspended when time travel omits resumeData | Should leave the step suspended when time travel omits resumeData. | pending | pending |
| `time-travel.ts:2627` | should not deliver a falsy value that fails the resumeSchema | Should not deliver a falsy value that fails the resumeSchema. | pending | pending |
| `title-generation.ts:16` | should complete stream with agent that could trigger title generation | Should complete stream with agent that could trigger title generation. | pending | pending |
| `title-generation.ts:37` | should serialize thread metadata in prepare | Should serialize thread metadata in prepare. | pending | pending |
| `title-generation.ts:56` | should prepare without memory options | Should prepare without memory options. | pending | pending |
| `tool-approval.ts:17` | should include requireToolApproval in workflow options when set globally | Should include requireToolApproval in workflow options when set globally. | pending | pending |
| `tool-approval.ts:43` | should set requireToolApproval to false by default | Should set requireToolApproval to false by default. | pending | pending |
| `tool-approval.ts:68` | should register tool with requireApproval flag | Should register tool with requireApproval flag. | pending | pending |
| `tool-approval.ts:94` | should handle multiple tools with mixed approval requirements | Should handle multiple tools with mixed approval requirements. | pending | pending |
| `tool-approval.ts:133` | should serialize tool approval state in workflow input | Should serialize tool approval state in workflow input. | pending | pending |
| `tool-approval.ts:163` | should handle tool approval with autoResumeSuspendedTools option | Should handle tool approval with autoResumeSuspendedTools option. | pending | pending |
| `tool-approval.ts:193` | should stream with requireToolApproval option | Should stream with requireToolApproval option. | pending | pending |
| `tool-approval.ts:221` | should include onSuspended callback option in stream | Should include onSuspended callback option in stream. | pending | pending |
| `tool-approval.ts:253` | should preserve tool metadata through workflow input | Should preserve tool metadata through workflow input. | pending | pending |
| `tool-approval.ts:288` | should propagate defaultOptions.requireToolApproval | Should propagate defaultOptions.requireToolApproval. | pending | pending |
| `tool-concurrency.ts:18` | should include toolCallConcurrency in workflow options | Should include toolCallConcurrency in workflow options. | pending | pending |
| `tool-concurrency.ts:53` | should prepare with tool when toolCallConcurrency not specified | Should prepare with tool when toolCallConcurrency not specified. | pending | pending |
| `tool-concurrency.ts:76` | should set toolCallConcurrency to 1 for sequential execution | Should set toolCallConcurrency to 1 for sequential execution. | pending | pending |
| `tool-concurrency.ts:113` | should force sequential execution when requireToolApproval is true | Should force sequential execution when requireToolApproval is true. | pending | pending |
| `tool-concurrency.ts:150` | should handle tool-level requireApproval affecting concurrency | Should handle tool-level requireApproval affecting concurrency. | pending | pending |
| `tool-concurrency.ts:188` | should handle suspendSchema affecting concurrency | Should handle suspendSchema affecting concurrency. | pending | pending |
| `tool-concurrency.ts:227` | should handle negative toolCallConcurrency gracefully | Should handle negative toolCallConcurrency gracefully. | pending | pending |
| `tool-concurrency.ts:244` | should handle zero toolCallConcurrency | Should handle zero toolCallConcurrency. | pending | pending |
| `tool-concurrency.ts:261` | should handle very high toolCallConcurrency | Should handle very high toolCallConcurrency. | pending | pending |
| `tool-concurrency.ts:306` | should serialize toolCallConcurrency in workflow input | Should serialize toolCallConcurrency in workflow input. | pending | pending |
| `tool-suspension.ts:17` | should register tool with suspendSchema and resumeSchema | Should register tool with suspendSchema and resumeSchema. | pending | pending |
| `tool-suspension.ts:56` | should serialize suspendSchema and resumeSchema in workflow input | Should serialize suspendSchema and resumeSchema in workflow input. | pending | pending |
| `tool-suspension.ts:92` | should handle streaming with suspendable tool | Should handle streaming with suspendable tool. | pending | pending |
| `tool-suspension.ts:123` | should support autoResumeSuspendedTools option | Should support autoResumeSuspendedTools option. | pending | pending |
| `tool-suspension.ts:152` | should handle multiple tools with suspension capabilities | Should handle multiple tools with suspension capabilities. | pending | pending |
| `tool-suspension.ts:194` | should handle tool chain where one suspends | Should handle tool chain where one suspends. | pending | pending |
| `tool-suspension.ts:232` | should preserve memory context through suspension | Should preserve memory context through suspension. | pending | pending |
| `tool-suspension.ts:267` | should include suspension-related options in workflow input | Should include suspension-related options in workflow input. | pending | pending |
| `tool-suspension.ts:296` | should handle complex suspend/resume schema types | Should handle complex suspend/resume schema types. | pending | pending |
| `tool-suspension.ts:340` | should handle tool without suspendSchema executing normally | Should handle tool without suspendSchema executing normally. | pending | pending |
| `tool-suspension.ts:364` | should handle mixed tools - some with suspension, some without | Should handle mixed tools - some with suspension, some without. | pending | pending |
| `tool-workflow-execution.ts:32` | should suspend workflow when tool requires approval | Should suspend workflow when tool requires approval. | pending | pending |
| `tool-workflow-execution.ts:68` | should resume and complete after tool approval | Should resume and complete after tool approval. | pending | pending |
| `tool-workflow-execution.ts:117` | should complete with denial result when tool approval is denied | Should complete with denial result when tool approval is denied. | pending | pending |
| `tool-workflow-execution.ts:168` | should suspend workflow when tool calls suspend() | Should suspend workflow when tool calls suspend(). | pending | pending |
| `tool-workflow-execution.ts:206` | should resume and complete after in-execution suspension | Should resume and complete after in-execution suspension. | pending | pending |
| `tool-workflow-execution.ts:262` | should execute a single tool call and complete | Should execute a single tool call and complete. | pending | pending |
| `tool-workflow-execution.ts:302` | should execute multiple tool calls and complete | Should execute multiple tool calls and complete. | pending | pending |
| `tool-workflow-execution.ts:355` | should handle tool errors gracefully | Should handle tool errors gracefully. | pending | pending |
| `tools.ts:18` | should accept tools in agent config | Should accept tools in agent config. | pending | pending |
| `tools.ts:39` | should accept multiple tools | Should accept multiple tools. | pending | pending |
| `tools.ts:70` | should serialize tool metadata in workflow input | Should serialize tool metadata in workflow input. | pending | pending |
| `tools.ts:106` | should handle tools with complex input schemas | Should handle tools with complex input schemas. | pending | pending |
| `tracing.ts:132` | should provide tracingContext to step execution | Should provide tracingContext to step execution. | pending | pending |
| `tracing.ts:145` | should provide full TypeScript support for tracingContext | Should provide full TypeScript support for tracingContext. | pending | pending |
| `tracing.ts:163` | should provide tracingContext to all steps in workflow | Should provide tracingContext to all steps in workflow. | pending | pending |
| `uimessage.ts:16` | should accept UIMessageWithMetadata in prepare | Should accept UIMessageWithMetadata in prepare. | pending | pending |
| `uimessage.ts:42` | should handle messages with and without metadata | Should handle messages with and without metadata. | pending | pending |
| `uimessage.ts:68` | should preserve metadata through workflow serialization | Should preserve metadata through workflow serialization. | pending | pending |
| `uimessage.ts:102` | should handle content as string | Should handle content as string. | pending | pending |
| `uimessage.ts:122` | should handle content as array of parts | Should handle content as array of parts. | pending | pending |
| `uimessage.ts:145` | should handle empty content | Should handle empty content. | pending | pending |
| `uimessage.ts:167` | should stream with UIMessageWithMetadata input | Should stream with UIMessageWithMetadata input. | pending | pending |
| `uimessage.ts:193` | should handle metadata with nested objects | Should handle metadata with nested objects. | pending | pending |
| `uimessage.ts:231` | should handle metadata with special characters | Should handle metadata with special characters. | pending | pending |
| `uimessage.ts:258` | should handle null/undefined metadata values | Should handle null/undefined metadata values. | pending | pending |
| `uimessage.ts:286` | should handle message ID variations | Should handle message ID variations. | pending | pending |
| `uimessage.ts:322` | should handle assistant messages with metadata | Should handle assistant messages with metadata. | pending | pending |
| `usage.ts:15` | should include usage data in workflow input initialization | Should include usage data in workflow input initialization. | pending | pending |
| `usage.ts:31` | should track model configuration in workflow input | Should track model configuration in workflow input. | pending | pending |
| `usage.ts:50` | should pass includeRawChunks option to workflow | Should pass includeRawChunks option to workflow. | pending | pending |
| `usage.ts:67` | should pass model settings including temperature | Should pass model settings including temperature. | pending | pending |
| `usage.ts:88` | should initialize with zero accumulated usage | Should initialize with zero accumulated usage. | pending | pending |
| `usage.ts:106` | should prepare workflow with correct structure for accumulation | Should prepare workflow with correct structure for accumulation. | pending | pending |
| `usage.ts:126` | should handle multiple prepare calls independently | Should handle multiple prepare calls independently. | pending | pending |
| `usage.ts:150` | should pass temperature setting | Should pass temperature setting. | pending | pending |
| `usage.ts:167` | should handle missing model settings | Should handle missing model settings. | pending | pending |
| `usage.ts:182` | should serialize model config correctly | Should serialize model config correctly. | pending | pending |
| `usage.ts:203` | should pass maxProcessorRetries to workflow input | Should pass maxProcessorRetries to workflow input. | pending | pending |
| `usage.ts:220` | should default maxProcessorRetries to undefined when not specified | Should default maxProcessorRetries to undefined when not specified. | pending | pending |
| `v3-features.ts:16` | should serialize model config with version info | Should serialize model config with version info. | pending | pending |
| `v3-features.ts:33` | should complete stream with model | Should complete stream with model. | pending | pending |
| `variable-resolution.ts:1149` | should resolve trigger data | Should resolve trigger data. | pending | pending |
| `variable-resolution.ts:1200` | should provide access to step results via getStepResult helper | Should provide access to step results via getStepResult helper. | pending | pending |
| `variable-resolution.ts:1282` | resolves to the same values as getStepResult in a step execute | Resolves to the same values as getStepResult in a step execute. | pending | pending |
| `variable-resolution.ts:1306` | is available in branch conditions | Is available in branch conditions. | pending | pending |
| `variable-resolution.ts:1316` | sees the latest iteration in dowhile and dountil conditions | Sees the latest iteration in dowhile and dountil conditions. | pending | pending |
| `variable-resolution.ts:1326` | is available in sleep and sleepUntil fns | Is available in sleep and sleepUntil fns. | pending | pending |
| `variable-resolution.ts:1336` | is available in a .map(fn) mapping | Is available in a .map(fn) mapping. | pending | pending |
| `variable-resolution.ts:1347` | resolves to the state or only the named keys, with the step's own setState changes | Resolves to the state or only the named keys, with the step's own setState changes. | pending | pending |
| `variable-resolution.ts:1368` | is available in loop predicates, sleep fns, .map fns and branch conditions | Is available in loop predicates, sleep fns, .map fns and branch conditions. | pending | pending |
| `variable-resolution.ts:1387` | matches the sync state field | Matches the sync state field. | pending | pending |
| `variable-resolution.ts:1400` | should resolve trigger data from context | Should resolve trigger data from context. | pending | pending |
| `variable-resolution.ts:1442` | should resolve trigger data from getInitData | Should resolve trigger data from getInitData. | pending | pending |
| `variable-resolution.ts:1505` | should resolve variables from previous steps via .map() | Should resolve variables from previous steps via .map(). | pending | pending |
| `variable-resolution.ts:1568` | should resolve inputs from previous steps that are not objects | Should resolve inputs from previous steps that are not objects. | pending | pending |
| `variable-resolution.ts:1621` | should resolve inputs from previous steps that are arrays | Should resolve inputs from previous steps that are arrays. | pending | pending |
| `variable-resolution.ts:1674` | should resolve constant values via .map() | Should resolve constant values via .map(). | pending | pending |
| `variable-resolution.ts:1739` | should resolve fully dynamic input via .map() | Should resolve fully dynamic input via .map(). | pending | pending |
| `variable-resolution.ts:1800` | should resolve trigger data and DI requestContext values via .map() | Should resolve trigger data and DI requestContext values via .map(). | pending | pending |
| `variable-resolution.ts:1824` | should resolve dynamic mappings via .map() | Should resolve dynamic mappings via .map(). | pending | pending |
| `variable-resolution.ts:1851` | should resolve dynamic mappings via .map() with custom step id | Should resolve dynamic mappings via .map() with custom step id. | pending | pending |
| `variable-resolution.ts:1890` | interpolates \${inputData.<path>} | Interpolates \${inputData.<path>}. | pending | pending |
| `variable-resolution.ts:1902` | interpolates \${initData.<path>}, \${inputData.<path>}, \${state.<path>}, \${requestContext.<key>} | Interpolates \${initData.<path>}, \${inputData.<path>}, \${state.<path>}, \${requestContext.<key>}. | pending | pending |
| `variable-resolution.ts:1915` | interpolates \${stepResults.<stepId>.<path>} for a non-adjacent step | Interpolates \${stepResults.<stepId>.<path>} for a non-adjacent step. | pending | pending |
| `variable-resolution.ts:1927` | renders null/undefined placeholder values as empty string | Renders null/undefined placeholder values as empty string. | pending | pending |
| `variable-resolution.ts:1943` | JSON-stringifies a placeholder value that resolves to an object/array | JSON-stringifies a placeholder value that resolves to an object/array. | pending | pending |
| `variable-resolution.ts:1955` | throws when stepResults references a non-existent step | Throws when stepResults references a non-existent step. | pending | pending |
| `variable-resolution.ts:1969` | resolves an empty template to an empty string | Resolves an empty template to an empty string. | pending | pending |
| `variable-resolution.ts:1978` | passes through templates with no placeholders verbatim | Passes through templates with no placeholders verbatim. | pending | pending |
| `variable-resolution.ts:1986` | handles adjacent placeholders, placeholder-at-start, and placeholder-at-end | Handles adjacent placeholders, placeholder-at-start, and placeholder-at-end. | pending | pending |
| `variable-resolution.ts:2001` | leaves a stray `\$` in the literal portion alone | Leaves a stray `\$` in the literal portion alone. | pending | pending |
| `variable-resolution.ts:2009` | supports numeric path segments (array indexing via JS coercion) | Supports numeric path segments (array indexing via JS coercion). | pending | pending |
| `variable-resolution.ts:2017` | preserves newlines in multiline templates | Preserves newlines in multiline templates. | pending | pending |
| `variable-resolution.ts:2028` | resolves templates longer than the 1000-char serialization cap | Resolves templates longer than the 1000-char serialization cap. | pending | pending |
| `variable-resolution.ts:2043` | throws at workflow-definition time when a placeholder has whitespace inside | Throws at workflow-definition time when a placeholder has whitespace inside. | pending | pending |
| `variable-resolution.ts:2061` | throws at workflow-definition time when a placeholder is empty | Throws at workflow-definition time when a placeholder is empty. | pending | pending |
| `variable-resolution.ts:2079` | throws at workflow-definition time on an unknown namespace | Throws at workflow-definition time on an unknown namespace. | pending | pending |
| `variable-resolution.ts:2097` | accepts a bare \${stepResults.<stepId>} placeholder at workflow-definition time (scalar path) | Accepts a bare \${stepResults.<stepId>} placeholder at workflow-definition time (scalar path). | pending | pending |
| `variable-resolution.ts:2115` | throws at workflow-definition time when stepResults placeholder has no step id | Throws at workflow-definition time when stepResults placeholder has no step id. | pending | pending |
| `version-overrides.ts:19` | should pass requestContext-level versions through preparation | Should pass requestContext-level versions through preparation. | pending | pending |
| `version-overrides.ts:45` | should accept versions in stream options | Should accept versions in stream options. | pending | pending |
| `workflow-runs.ts:185` | should track workflow run status | Should track workflow run status. | pending | pending |
| `workflow-runs.ts:194` | should track workflow run with multiple steps | Should track workflow run with multiple steps. | pending | pending |
| `workflow-runs.ts:209` | should execute multiple runs of a workflow | Should execute multiple runs of a workflow. | pending | pending |
| `workflow-runs.ts:228` | should use provided runId | Should use provided runId. | pending | pending |
| `working-memory-context.ts:18` | should propagate thread and resource in prepare | Should propagate thread and resource in prepare. | pending | pending |
| `working-memory-context.ts:38` | should exclude thread/resource when no memory options | Should exclude thread/resource when no memory options. | pending | pending |
| `working-memory-context.ts:53` | should serialize custom tools alongside memory options | Should serialize custom tools alongside memory options. | pending | pending |
| `workspace.ts:20` | should store workspace in registry during preparation | Should store workspace in registry during preparation. | pending | pending |
| `workspace.ts:51` | should pass workspace to tool execution context | Should pass workspace to tool execution context. | pending | pending |
| `workspace.ts:105` | should work without workspace configured | Should work without workspace configured. | pending | pending |
| `workspace.ts:128` | should pass undefined workspace to tools when not configured | Should pass undefined workspace to tools when not configured. | pending | pending |
