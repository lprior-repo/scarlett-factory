# Agent instructions

## Implementation language (mandatory)

- All new Scarlett code is Rust: application code, helpers, automation, tests and
  tools.
- No Python (or any other scripting language) wrappers, and no shelling out to
  scripts, as application implementation. Use Rust crates and call libraries
  directly instead of spawning a script.
- Existing exceptions are not a precedent for new ones. If something genuinely
  cannot be done in Rust, stop and ask first.

## Worker model routing

- Every harness worker (subagent started with `task`, and any `message`-continued
  follow-up work) runs implementation work on `ai-deals/auto` in this project:
  pass `model: "ai-deals/auto"` on each `task` call. Workers do not inherit the
  session's Astra scheduling model by default.
- Astra is for scheduling and review only: the session that plans, dispatches,
  coordinates and reviews. Astra does not implement changes in this project.
- If a task genuinely cannot be done on `ai-deals/auto`, stop and ask before
  falling back to Astra (or any other model) for implementation.
- Run as many `ai-deals/auto` workers concurrently as the independent tasks
  need, up to 70 at a time. That is a ceiling, not a target: split only work
  that is truly independent and keep one owner per file.
- These routing rules apply to this project only. Do not change global rig
  settings or other projects' configuration to enforce them.

## Secrets

- Never pass secrets to a model: no API keys, tokens, passwords, private keys,
  session cookies, `.env` values or connection strings in prompts, subagent
  briefs, commit messages, patches or logs. Refer to an environment variable or
  secret-manager entry by name and let the shell or tooling resolve it.
- Keep secrets out of `task` briefs and `message` text too; a worker prompt is a
  model call like any other.
