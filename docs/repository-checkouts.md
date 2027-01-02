# Repository checkouts and publishing

Set `SCARLETT_TURN_PROVIDER_URL` and `SCARLETT_TURN_MODEL` to enable dispatch and direct turns. Set `SCARLETT_TURN_PROVIDER_KEY` for an authenticated provider. Enable this only for a database whose pending local work you intend to execute. The provider receives the prompt and conversation history.

For Cargo tools, set `SCARLETT_CARGO` and `SCARLETT_RUSTC` to absolute toolchain executables and configure a dedicated `SCARLETT_SANDBOX_WORKTREE`. The native systemd service supplies a private `SCARLETT_SANDBOX_TEMP` under the user runtime directory. Systemd removes it when the service stops. For manual launches or an override in `native.env`, supply and clean up your own dedicated scratch directory. The sandbox requires `/usr/bin/bwrap` 0.10.0 or newer, which added `--ro-bind-fd`, `/usr/bin/prlimit`, and a toolchain containing Cargo, rustc and rustdoc in the same bin directory. Repository operations also need `/usr/bin/timeout` and Git.

The sandbox runs offline with a private Cargo home. For a checkout with crates.io dependencies, run `cargo vendor --locked --versioned-dirs /absolute/path/to/vendor` in a trusted copy of the pinned revision. Set `SCARLETT_CARGO_VENDOR` in `native.env` to that directory outside the worktree and scratch directory. Keep the tree in sync with the lockfile. This setup covers registry crates. Git dependencies need separate handling.

The `run_cargo_check` and `run_cargo_test` approvals can specify a repository-relative `directory` containing both `Cargo.toml` and `Cargo.lock`. Omit it for a root workspace. The sandbox mounts the entire checkout read-only so sibling dependencies remain available. The directory and both files must be real paths inside the checkout.

In a native release configured with a GitHub access token, open the factory’s repository settings and choose **Load GitHub repositories**. This checks the configured account with GitHub. Choose **Connect installation**, select a repository with push access, then choose **Link repository**. The displayed link ID identifies the project repository. The per-user default and reviewer credentials in Connections are separate from the server’s configured account.

To use pinned repositories, point `SCARLETT_LOCAL_REPOSITORY_MAP` at an absolute path to an operator-managed JSON file outside both directories. Replace the placeholders below with the project UUID, the project's repository **link** UUID and a full commit hash.

```json
[{
  "org_id": "local",
  "factory_project_id": "<project-id>",
  "project_repository_id": "<link-id>",
  "mirror_path": "/srv/scarlett/mirrors/project.git",
  "revision": "<full-commit-hash>"
}]
```

Omit `project_repository_id` only for an unlinked project. Git defaults to `/usr/bin/git`, configurable via `SCARLETT_GIT`. Each mapped run fetches one pinned commit into a private temporary directory. Missing or ambiguous entries fail closed. Direct turns have no repository access when a map is configured. Without a map, unlinked trusted sessions can use the configured worktree.

## Approved remote publishing

For a remote repository replace `mirror_path` with `remote_url`. The operator controls the source, revision, credential name and optional new branch. Keep the JSON file outside the checkout and restrict writes to the operator.

```json
[{
  "org_id": "local",
  "factory_project_id": "<project-id>",
  "project_repository_id": "<link-id>",
  "remote_url": "https://github.com/example/project.git",
  "revision": "<full-commit-hash>",
  "token_env": "SCARLETT_GIT_PROJECT_TOKEN",
  "publish_branch": "scarlett/work-123"
}]
```

Use a canonical HTTPS URL with no credentials, query or fragment. HTTP is accepted only on an explicit 127.0.0.1 port. For private access, set the named `SCARLETT_GIT_*` variable in the service environment to a repository-scoped token. Git uses HTTP Basic with username `x-access-token` and follows no redirects. Omit `token_env` for anonymous fetch. The server requires `/usr/bin/timeout` and limits each Git operation to 120 seconds.

Omit `publish_branch` for read-only access. Local Work runs with a destination can request one unified patch to edit tracked regular files or add new regular files, including new directories. Deletions, renames, mode changes, symlinks and submodules are refused. Approve each tool call separately.

Review the full diff and run an unfiltered `run_cargo_test` for the package. A check alone, a filtered test or a run with zero tests is insufficient for [publication](../crates/scarlett-server/src/api/sessions/turn-repository.rs). If the pinned base contains `.scarlett-verification-policy.json`, the required tests for that package must also pass. Compare the tree hash from `factory_apply_patch` with the `factory_publish` request. A new patch invalidates earlier evidence.

For this new-branch workflow, use a fresh branch name for each publication. Publication creates the branch with the pinned parent. It does not open or merge a pull request.

For a private certificate authority, set `SCARLETT_GIT_CA_FILE` to the absolute path of a readable PEM trust bundle. Git uses this bundle for HTTPS connections and still checks the server certificate. The service rejects HTTP remotes when this setting is present.

Temporary checkouts are removed when the run releases its workspace. After a crash or forced shutdown, inspect the dedicated sandbox temporary directory for abandoned `scarlett-run-*` checkouts before reusing the host.
