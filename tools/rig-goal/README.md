# Goal for Rig

`/goal` asks the current root agent to keep working toward one objective across turns. Merely loading the plugin or opening a session starts no goal work. Only `start` and `resume` authorize a batch of turns.

## Installation

From the root of the Scarlett checkout, run `rig plugin list` first. If `goal::GoalPlugin` is already registered or another plugin provides `/goal`, do not add a second copy. For a new installation, run:

```sh
rig plugin add goal::GoalPlugin --path ./tools/rig-goal
rig plugin check --build
```

This registers the checkout path in your Rig settings, not just for Scarlett. Keep the checkout available. Use `/reload` or restart Rig to load the plugin.

## Example: Scarlett

Open Rig in the Scarlett checkout. Use the slash command in the root agent, for example:

```text
/goal start --turns 4 Run the existing Rust tests for Scarlett, fix any failures in scope, and report the exact checks and results. Follow AGENTS.md. Ask before changing scope. Do not commit.
```

Use `/goal status` to check progress. If the agent asks a question, answer it in the conversation and wait for the current turn to finish. Then use `/goal resume --turns 2` if you want two more goal turns. Use `/goal clear` before starting a different objective.

| Command | Effect |
| --- | --- |
| `/goal start [--turns N] <objective>` | Start on an idle root agent with no saved goal. The objective can be up to 8192 bytes. |
| `/goal` or `/goal status` | Show the objective, state, turns dispatched, allowance and any pause reason or completion evidence. |
| `/goal pause` | Prevent further goal deliveries. Use Rig's normal stop control to interrupt work already running. |
| `/goal resume [--turns N]` | Authorize a fresh batch for a paused goal on an idle agent. Defaults to the previous allowance. |
| `/goal clear` | Forget the saved goal and prevent further deliveries. Does not cancel running work or erase conversation history. |

**The allowance is not a cost cap.** The default is 8 goal turns, configurable from 1 to 100. The initial prompt counts as one dispatch. Each turn may involve multiple billed model calls, retries, tools and workers. The plugin suggests parallel batches for independent work under project rules; it does not change model routing, set worker counts, grant approvals or bypass any gates. Do not put secrets in objectives or reports; they can be saved in the session.

## When work continues

Each goal prompt asks for exactly one of these final lines:

- `GOAL_COMPLETE: cargo test passed all 23 parser tests` — stop and save the agent's reported evidence. Review the transcript; the plugin does not independently verify the claim.
- `GOAL_BLOCKED: need a decision on the supported input format` — pause for user input or approval.
- `GOAL_CONTINUE: reproduced the failure; next fix the parser` — send one reminder if the allowance permits.

Ordinary nonempty progress reports also continue. Empty answers, malformed or conflicting markers, missing or placeholder evidence, answers ending in a question, and recognized English blocker or approval phrases pause the goal. Phrase detection is heuristic; use `GOAL_BLOCKED:` for an unambiguous stop. A failed or stopped turn, user intervention in the turn, or exhaustion of the allowance does not trigger another reminder.

Goals belong to individual agents. Forks start empty, and subagents cannot run `/goal`. The objective and progress survive session restoration, but the plugin does not replay prompts or automatically resume a saved goal. Rig's own handling of an already running turn is independent of the plugin.
