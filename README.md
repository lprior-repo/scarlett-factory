# Scarlett — self-hosted software factory

Scarlett turns work items into plans, tested changes and code reviews. The Rust server (`dev`) runs on loopback with PostgreSQL and a Dioxus web interface. Evaluate it on a dedicated host with a disposable database. A working board does not mean a model, verifier or remote repository is connected.

## Start here

1. [Install and operate Scarlett](deploy/README.md): service setup, model routing, spending, GitLab intake, backups and rollback.
2. [Connect a repository](docs/repository-checkouts.md): pin a revision, configure offline Cargo tools and approve publication.
3. [Verify a release](verification/README.md): run the release checks, test local publication and inspect review evidence.

## What Scarlett can do

| Task | What to expect |
| --- | --- |
| Organize work | Create cards, edit boards and order intake rules. The [Work board](crates/scarlett-runtime/src/boards/work_seed.rs) includes Intake, Triage, Planning, Building and Review. Its working phases start manually by default, and submitted plans need approval. |
| Connect repositories | Link GitHub or GitLab repositories. With intake configured, Scarlett can poll open GitHub issues and GitLab merge requests. |
| Review changes | Track new MR commits on the same card and record a verdict for the reviewed commit. [Posting comments](deploy/README.md#gitlab-review-setup) is a separate opt-in. |
| Run coding tasks | Choose a direct model or the [embedded Auto router](deploy/README.md#model-routing). Agents can propose a patch, run sandboxed Cargo tests and request publication of the tested tree. Publishing a branch does not merge it. |
| Operate a fleet | Inspect queue capacity, blocked work, verification and usage in **Operations**. Pause intake, reconcile charges and inspect held turns with `dev fleet-control`. The daily report summarizes flow, failures, published cards and recorded costs. |

To try the board without a model, open `http://127.0.0.1:4112/dioxus/` after installation. Choose **Work → New work item**, enter a title and select **Create work item**. Reload and reopen the card to check persistence. Use **Routing** to inspect intake rules and history.

## What to update next

1. **Finish GitLab setup in the UI.** Let operators enable intake, confirm the destination and see whether comment posting is disabled, pending or complete. Repeat the [two-push fixture](crates/scarlett-server/src/api/factory-gitlab-backlog-tests.rs) on a hosted test project with a real reviewer: one MR, one card and one comment updated to the second commit.
2. **Bring the embedded router in line with Billion Token Router.** Scarlett builds [its own router](crates/scarlett-router/). Its [local model](crates/ai-deals-core/src/domain.rs) is still Qwen4. Separate the GPU model from the scoring baseline, test Muse Glimmer routing and verify secret redaction for requests, streamed replies, errors and logs.
3. **Qualify a release from a clean checkout.** Run the [release gate and publication checks](verification/README.md). Keep evidence for the tested revision, including refusal of invalid receipts. Health checks and archived model results are not release evidence.

## Code layout

`scarlett-core` makes deterministic decisions, `scarlett-runtime` runs adapters and workers, `scarlett-server` serves HTTP, and `scarlett-web` builds the UI. Run `cargo run --locked -p scarlett-server --example architecture` from the repository root to check package boundaries.

License: Apache-2.0.
