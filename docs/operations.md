# Scarlett operator guide

This guide sets up one Scarlett server for one Linux user and one PostgreSQL database. It follows the order you do the work on a new machine.

Scarlett is not production-ready. The implementation is incomplete. The [web route gaps](../verification/legacy-rust/parity/web-route-native-gaps.md) and [native UI gaps](../verification/legacy-rust/parity/ui-native-only-gaps.md) list what is missing. Read [Known limits](#14-known-limits) before you start a run. Several of them affect safety and money.

Commands run from the repository root unless a step says otherwise. Paths that start with `~/` belong to the service user.

## 1. Requirements

Host:

- Linux with a systemd user manager. `systemctl --user` must work for the service user.
- Kernel 5.14 or later. The process limit in the sandbox counts per user namespace only from that version. Earlier kernels were not tested.
- The memory and pids controllers must be delegated to the user manager. Otherwise `MemoryMax` and `TasksMax` do nothing. This project has tested the restart and start-limit rules on systemd 255 with stand-in programs, but not these limits. Check that the user manager has both controllers:

  ```bash
  cat /sys/fs/cgroup/user.slice/user-$(id -u).slice/user@$(id -u).service/cgroup.controllers
  ```

- Ubuntu 23.10 and later may block unprivileged user namespaces with AppArmor. The check in `scripts/require-tool.sh` names Ubuntu 24.04. When it is blocked, bubblewrap fails. The fix is a host-wide change:

  ```bash
  sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0
  ```

  This lasts until the next reboot. Keeping it needs a file in `/etc/sysctl.d/`. The setting turns off an AppArmor protection for the whole machine. Decide that yourself.

Packages:

- bubblewrap 0.10.0 or newer, at `/usr/bin/bwrap`. The sandbox uses that exact path.
- util-linux, which provides `/usr/bin/prlimit` and `/usr/bin/choom`. The sandbox uses those paths.
- git, jq, curl and rustup.
- PostgreSQL 16 server with the pgvector extension. Only PostgreSQL 16 was tested.
- The PostgreSQL client tools `psql`, `pg_dump` and `pg_restore`. Their major version must not be newer than the server's. The backup and restore scripts refuse newer tools. Put the right version first on `PATH`, for example `PATH=/usr/lib/postgresql/16/bin:$PATH`.
- Do not put PgBouncer between the server and PostgreSQL unless it passes the `options` startup parameter through. Without it the server cannot pin its schema search path.

Toolchain:

- Rust 1.97.1. `rust-toolchain.toml` selects it when rustup runs in the checkout.
- The `wasm32-unknown-unknown` target: `rustup target add wasm32-unknown-unknown`.
- Dioxus CLI 0.7.12 as `dx` on `PATH`, or its full path in `DX_BIN`. The installer runs `dx build`.
- Node.js is not needed to run the server.

## 2. Release gate

The release gate is the local check for this checkout. It does not use GitHub Actions. Run it from the repository root:

```bash
moon run scarlett:release-gate
```

The task runs `scripts/release-gate.sh`. You can run that script yourself. It does the same without moon.

The gate first checks that every tool is there and stops with a message if one is missing. Then it runs all parts, one after the other. It fails if any part failed and names those parts at the end.

Requirements:

- moon 2.6.10 or newer, unless you run the script yourself. `.moon/workspace.yml` sets this.
- A normal user. The gate refuses root, because `initdb` and several tests do.
- bubblewrap and util-linux, as in section 1.
- PostgreSQL 16 or newer server and client programs on `PATH`, with pgvector. On Ubuntu they are in `/usr/lib/postgresql/16/bin`.
- Chromium as `chromium` and its driver as `chromedriver` on `PATH`. Two tests drive a browser.
- `SCARLETT_EMBED_ORT_DYLIB` set to an ONNX Runtime library (`libonnxruntime.so`), and the `fast-bge-small-en-v1.5` model in `~/.cache/scarlett/fastembed-models/` or in the directory that `SCARLETT_EMBED_MODEL_DIR` names. One test compares local embeddings with recorded ones.
- The `wasm32-unknown-unknown` target.
- Port 54339 free on 127.0.0.1.

You do not set a database. The gate ignores your `DATABASE_URL`, and starts throwaway PostgreSQL clusters that it removes afterwards. They use a private Unix socket. During `release-test-crates` the cluster also listens on 127.0.0.1:54339 with the login `factory`/`factory`, which some tests expect. Other users of the machine could log in to that throwaway cluster while the tests run.

To run one part, use its task or its script argument:

| Task | Argument | What it runs |
| --- | --- | --- |
| `release-check-tools` | `tools` | Only the check that every tool is there. |
| `release-test-crates` | `crates` | `cargo test --locked` for `scarlett-core`, `scarlett-runtime`, `scarlett-server` and `scarlett-web`. |
| `release-test-review-approval` | `review-approval` | `cargo test --locked` for `verification/legacy-rust/review-approval-rs`. |
| `release-check-web-wasm` | `web-wasm` | `cargo check` of `scarlett-web` for `wasm32-unknown-unknown`. |
| `release-test-database` | `database` | The PostgreSQL tests named in `scripts/ci-database-tests.txt`. |
| `release-test-postgres-safety` | `postgres-safety` | `scripts/ci-postgres-safety.sh`. |
| `release-test-board-browser` | `board-browser` | Builds the web app and opens the Work board and a card page in Chromium. |

These tasks belong to the root project only and do not run in `moon ci`.

Known gaps in the gate:

- `release-test-crates` is the largest part. It needs about 8 GB and can take hours on a 2-core machine.
- The gate does not run `cargo fmt --check` or clippy. `cargo fmt --check` fails today, with about 3,000 hunks.
- PostgreSQL tests that are marked `ignored` run only if `scripts/ci-database-tests.txt` or `scripts/ci-postgres-safety.sh` names them. Many older ones are not named.

## 3. Build and install

1. Clone the repository to a path you keep, for example `~/src/scarlett-factory`. Check out the release you want.

2. Create the environment file. It holds secrets, so keep it private.

   ```bash
   mkdir -p ~/.config/scarlett
   cp --no-clobber deploy/native.env.example ~/.config/scarlett/native.env
   chmod 600 ~/.config/scarlett/native.env
   ```

   Set `DATABASE_URL` to the database you created. Percent-encode special characters in the password.

3. Set `FACTORY_CREDENTIAL_ENCRYPTION_KEY`. For a new database, generate a key with `openssl rand -base64 32`. For an existing database, use the key that encrypted its credentials. The server needs a 32-byte key, encoded in base64. Store a second copy of the key somewhere else. The database dump does not contain it, so a restored database cannot read its stored credentials without it.

4. Stage a release. Staging does not change the active release or the units.

   ```bash
   scripts/install-service.sh --stage
   ```

   The command prints the release path, which is under `~/.local/lib/scarlett-native/`. The release holds one program, `scarlett-native`. It runs the server, the verifier (`scarlett-native verify`) and the operator commands (`scarlett-native fleet-control`).

5. Activate the release. Use the path from step 4.

   ```bash
   scripts/install-service.sh --activate /absolute/path/to/release.XXXXXXXX
   systemctl --user daemon-reload
   ```

   Activation switches the `current` link and both unit links. It does not start or restart anything. It creates the state directories under `~/.local/state/scarlett/`. It also creates the verifier key pair in `~/.config/scarlett/verifier/` once. The installer never prints the keys and never replaces an existing pair.

Without arguments the installer stages and activates in one step. Use the two-step form above to review `native.env` before activation.

## 4. Verifier setup

Publishing needs a receipt signed by `scarlett-native-verifier.service`. The server writes a request to `~/.local/state/scarlett/verification/requests` and waits for the answer. Run these blocks in order, in one shell, as the service user. Each block depends on the ones before it.

You need the project UUID and the repository link UUID from the factory's repository settings.

1. Fill in your values. `required_tests` holds names exactly as `cargo test` prints them.

   ```bash
   umask 077
   repository=https://github.com/example/project.git
   branch=main
   publish_branch=scarlett/work-1
   project=00000000-0000-4000-8000-000000000001
   link=00000000-0000-4000-8000-000000000002
   package=my-crate
   required_tests='["adds_pair"]'
   ```

2. Derive the paths. Repeat blocks 1 and 2 whenever you open a new shell.

   ```bash
   config=$HOME/.config/scarlett
   state=$HOME/.local/state/scarlett
   map=$config/repositories.json
   mirror=$state/mirrors/$(basename "$repository" .git).git
   ```

3. Create the verifier's bare mirror. For a private repository, Git asks for your credentials here. The verifier never uses the network.

   ```bash
   mkdir -p "$state/mirrors" "$state/worktree"
   git clone --mirror "$repository" "$mirror"
   ```

4. Write the server's repository map. This replaces an existing map. If you have one, add the entry by hand. For a private repository, also add `"token_env": "SCARLETT_GIT_<NAME>"` to the entry and set that variable in `native.env`. The variable name must start with `SCARLETT_GIT_`.

   ```bash
   jq -n --arg project "$project" --arg link "$link" --arg url "$repository" \
     --arg branch "$publish_branch" --arg revision "$(git -C "$mirror" rev-parse "refs/heads/$branch")" \
     '[{org_id: "local", factory_project_id: $project, project_repository_id: $link,
        remote_url: $url, publish_branch: $branch, revision: $revision}]' > "$map"
   ```

5. Write the verifier's policy from that map. The policy approves nothing that it does not list. By default a candidate may change only the `*.rs` files under the package's `src/`.

   ```bash
   jq --arg url "$repository" --arg mirror "$mirror" --arg ref "refs/heads/$branch" \
     --arg package "$package" --argjson tests "$required_tests" \
     '{repositories: [.[] | select(.remote_url == $url)
        | {org_id, factory_project_id, project_repository_id, repository: .remote_url,
           mirror_path: $mirror, trusted_ref: $ref,
           packages: [{name: $package, required_tests: $tests}]}]}' \
     "$map" > "$config/verifier/policy.json"
   ```

6. Name the toolchain for both services. `rustup which` gives the real files. The shims in `~/.cargo/bin` do not work here. The server compares the toolchain value with the receipt, so both must come from the same `rustc`.

   ```bash
   cargo=$(rustup which cargo)
   rustc=$(rustup which rustc)
   printf 'SCARLETT_CARGO=%s\nSCARLETT_RUSTC=%s\n' "$cargo" "$rustc" > "$config/verifier/verifier.env"
   {
     printf 'SCARLETT_SANDBOX_WORKTREE=%s\n' "$state/worktree"
     printf 'SCARLETT_LOCAL_REPOSITORY_MAP=%s\n' "$map"
     printf 'SCARLETT_CARGO=%s\nSCARLETT_RUSTC=%s\n' "$cargo" "$rustc"
     printf 'SCARLETT_VERIFIED_TOOLCHAIN="%s"\n' "$("$rustc" -Vv)"
   } >> "$config/native.env"
   ```

   The quoted toolchain value spans several lines. After a toolchain update, run this block again. The last value of a repeated setting wins.

7. Only for packages with crates.io dependencies: vendor them from the trusted revision, for both services.

   ```bash
   git clone "$mirror" "$state/vendor-source"
   (cd "$state/vendor-source" && cargo vendor --locked --versioned-dirs "$state/vendor")
   printf 'SCARLETT_CARGO_VENDOR=%s\n' "$state/vendor" | tee -a "$config/native.env" >> "$config/verifier/verifier.env"
   ```

   When a lockfile names a crates.io package that this directory lacks, the server downloads it, checks it against the lockfile's checksum and adds it. This needs write access to the directory. Git dependencies and other registries are not downloaded; vendor them yourself.

8. Restart both services. A running server keeps its old settings until it restarts.

   ```bash
   systemctl --user daemon-reload
   systemctl --user enable scarlett-native.service scarlett-native-verifier.service
   systemctl --user restart scarlett-native.service scarlett-native-verifier.service
   systemctl --user --no-pager status scarlett-native-verifier.service
   ```

   The log should say `Independent verifier is serving requests`. If the verifier unit is inactive with an unmet condition, `verifier.env` or `policy.json` is missing. Read decisions with `journalctl --user -u scarlett-native-verifier`.

### Move to a newer base

Do this before each new pinned revision. The verifier refuses a base that its mirror does not have on the trusted branch. You do not need to restart anything. Both files are read when they are used.

```bash
git -C "$mirror" fetch --prune origin
jq --arg url "$repository" --arg revision "$(git -C "$mirror" rev-parse "refs/heads/$branch")" \
  'map(if .remote_url == $url then .revision = $revision else . end)' "$map" > "$map.new"
mv "$map.new" "$map"
```

Use a new `publish_branch` for each publication. If a dependency that is not from crates.io changed, vendor again.

### Follow a branch and let cards run to a pull request

Instead of pinning a commit by hand, a `repositories.json` entry can follow the trusted branch. Each run then starts from the newest commit, pushes its own branch and opens a pull request.

```json
{
  "org_id": "local",
  "factory_project_id": "<project UUID>",
  "project_repository_id": "<link UUID>",
  "remote_url": "https://github.com/example/project.git",
  "mirror_path": "/home/me/.local/state/scarlett/mirrors/project.git",
  "revision": "refs/heads/main",
  "publish_branch": "scarlett/card-{start}",
  "token_env": "SCARLETT_GIT_TOKEN",
  "unattended": true,
  "toolchain": {
    "cargo": "/home/me/.rustup/toolchains/1.100.0-x86_64-unknown-linux-gnu/bin/cargo",
    "rustc": "/home/me/.rustup/toolchains/1.100.0-x86_64-unknown-linux-gnu/bin/rustc",
    "version": "<output of that rustc -Vv>"
  }
}
```

- `revision` set to `refs/heads/<branch>` needs both `mirror_path` and `remote_url`. The server fetches the branch into the mirror when a run starts. Branches under `scarlett/` are refused.
- `{start}` in `publish_branch` becomes the id of the run start, so no two runs share a branch.
- After a push, the server opens a pull request against the followed branch and attaches it to the card. The token needs permission to push and to open pull requests. Merging stays with you. A review run checks out the head of that pull request.
- `toolchain` is optional and replaces `SCARLETT_CARGO`, `SCARLETT_RUSTC` and `SCARLETT_VERIFIED_TOOLCHAIN` for this repository. Set `toolchain` with the same `cargo` and `rustc` in the repository's `policy.json` entry.
- `unattended` lets card runs patch, test and publish without asking a person. The agent then has no tool to ask questions. Permission rules saved as "ask" or "deny" still apply. Chat sessions still ask.
- To let cards move by themselves, also turn on automatic start for the board's phases and automatic approval for the plan.

Vendor again when the followed branch changes a dependency that is not from crates.io.

### Review GitLab merge requests

The server polls GitLab for open merge requests, so it needs no webhook. It reviews each one that is not a draft, and reviews it again after a push.

1. In `native.env`, set `GITLAB_ACCESS_TOKEN` to a token with the `api` scope, and `SCARLETT_GIT_GITLAB` to a token with `read_repository`. One token can do both.
2. Connect each GitLab project to a Scarlett project and enable intake for it. Turn on automatic start for the board's review phase.
3. Add a `repositories.json` entry as above, with `"token_env": "SCARLETT_GIT_GITLAB"` and `"unattended": true`. Leave out `publish_branch` for a project that is only reviewed. Without `unattended`, the review stops at its first test run, waits for an approval and fails after ten minutes; the card then says that nobody answered.
4. For a Rust project, set `SCARLETT_CARGO_VENDOR` (section 4, step 7). Missing crates.io packages are added by themselves; vendor Git dependencies yourself.
5. Add a spending policy entry for the project (section 5).
6. To post verdicts on merge requests, list the allowed projects in `native.env`. Everyone who can see the merge request sees the comment. Without this setting nothing is posted.

   ```bash
   SCARLETT_REVIEW_COMMENTS=gitlab:gitlab.com/<project id>,github:<owner>/<repo>
   ```

7. Restart the server.

Each merge request gets one comment. A later review updates it. To run a review again by hand, move the card to intake and back to the review stage.

### Verifier settings and limits

- `SCARLETT_VERIFICATION_WAIT_SECONDS` in `native.env`: how long a publish waits for the verifier. Whole seconds from 1 to 540. The default is 300. The wait also ends 30 seconds before the ten-minute turn limit. A package whose clean build and tests take longer cannot be published.
- `SCARLETT_VERIFICATION_REQUESTS`, `SCARLETT_VERIFIED_RECEIPTS` and `SCARLETT_ARTIFACT_STORE`: if you change one in `native.env`, set the same value in `verifier.env`.
- The server reads `policy.json` for each patch, so it needs no restart. The verifier reads the policy when it starts, so restart the verifier after a change.
- A package without required tests is refused at start. To accept one anyway, set `"required_tests": []` and `"allow_no_required_tests": true` for it. Any passing test then counts, including one the candidate wrote.
- To check requirements with tests the agent never sees, list `holdouts` for a package: `"holdouts": [{"clause": "REQ-7", "file": "/home/me/.config/scarlett/verifier/holdouts/req_7.rs"}]`. Each file is one integration test file for that package, with at least one test. Keep the files outside the repository and the shared directories, and closed to writing by other accounts.
  - They run after the visible tests pass. If one fails, the agent is told the clause id and nothing else. The verifier log may show more.
  - They cost one more build and test run per publish, and one more per clause after a failure. Raise `SCARLETT_VERIFICATION_WAIT_SECONDS` if needed. At most 16 clauses for each package.
  - An older release refuses a policy with `holdouts`. Remove the list before you roll back past this feature.
- Use one policy entry per repository URL.
- To allow more paths, list path patterns under `editable` for a package. The list replaces the default. Patterns start at the repository root and are case-sensitive. `*` matches inside one name. `**` matches any number of directories.

  ```json
  {"repositories": [{
    "org_id": "local",
    "factory_project_id": "<project UUID>",
    "project_repository_id": "<link UUID>",
    "repository": "https://github.com/example/project.git",
    "mirror_path": "/home/me/.local/state/scarlett/mirrors/project.git",
    "trusted_ref": "refs/heads/main",
    "packages": [
      {"name": "app", "required_tests": ["starts_and_stops"],
       "editable": ["crates/app/src/**/*.rs", "crates/core/src/**/*.rs"]},
      {"name": "core", "required_tests": ["adds_pair"]}
    ]
  }]}
  ```

- Before you widen `editable`, check that nothing on the list changes how the build or the tests run. Leave out scripts, linker files, vendored crates, `tests/` and test data. Do not use `**` for a whole package or repository.

Some paths stay closed whatever the policy says: file mode changes, links, submodules, executable files, `.cargo/`, `Cargo.toml`, `Cargo.lock`, `rust-toolchain*`, `.gitattributes`, the policy file, `build.rs` beside a manifest, and build-time packages. A refusal names the path and says whether the operator can allow it.

The server's early check is best effort. The verifier decides. A patch that the server accepts can still be refused when the agent publishes.

### What a receipt does not prove

A receipt shows that the pinned tests passed for this tree. It is not proof against hostile code.

- Library code runs in the same process that reports the results. Such code can print a complete, consistent false report and exit with success. The verifier catches added, repeated, missing or inconsistent result lines. It cannot catch a whole false report.
- Build code and tests can read files on an editable path. The verifier does not check what they read. Keep such files out of `src/`.
- Tests inside `src/` are matched by name only. A candidate can empty their body. Put required tests under `tests/`.

Review the diff before you merge a published branch. Look for code that writes to standard output, exits the process or runs before `main`, and for changes to any file that a build script, macro or test includes.

### Protect the signing key

By default the server and the verifier run as the same OS user. Anything that runs as that user can read the signing key. Build and test jobs run in bubblewrap, which does not mount `/home`, so candidate code cannot read the key. The server's environment never names the key. The verifier's environment has no database URL or tokens.

A separate account closes the gap. It needs root once. In outline: create a `scarlett-verify` account and a shared group; put the requests and receipts directories in a path both accounts can use; give the verifier its own scratch directory, policy, compiler image directory, toolchain and bare mirror; generate its key pair as that account; and copy only the public key to the server user's `verifier.pub`. Run `scarlett-native verify serve` as that account. Then disable the server user's verifier unit. Git refuses a mirror owned by another user, so the mirror must belong to the verifier account. The verifier will log `could not persist rejection` because its view of the artifact store is read-only. The rejection still reaches the server.

### Verifier upkeep

- The verifier keeps a build cache in `~/.cache/scarlett/verifier-images`. Nothing removes old entries. Each verified tree can add up to 2 GB. When the cache grows too large, stop the verifier, delete that directory and start the verifier again. The next build is slower.
- `Could not remove ...; delete it by hand` in the log names scratch space that a test left behind. The verifier keeps serving, but the space stays in use.

## 5. Spending policy

Every provider call that an agent makes is charged against a funding policy. The policy is a JSON file. Point to it in `native.env`. The path must be absolute, and the server reads the file when it builds the turn controller, so restart after you change it.

```bash
SCARLETT_FUNDING_POLICY=/absolute/path/to/funding-policy.json
```

The file has one list, `entries`. One entry can fund every card of a project. It uses camelCase names:

```json
{"entries": [{
  "providerFundingScope": "example-scope",
  "provider": "openai",
  "model": "example-model",
  "credentialScope": "user",
  "orgId": "local",
  "projectId": "<factory project id>",
  "projectLimitMicrousd": 200000000,
  "limitMicrousd": 50000000,
  "perCallMaxMicrousd": 5000000,
  "retryPolicy": {"generationCap": 2, "reservationMicrousd": 5000000, "retryDelayMs": 5000},
  "pricing": {
    "inputMicrousdPerMillion": 3000000,
    "outputMicrousdPerMillion": 15000000,
    "cachedInputReadMicrousdPerMillion": 300000,
    "cacheWriteMicrousdPerMillion": 3750000,
    "reportedModels": ["model-name-the-provider-reports"]
  }
}]}
```

The numbers above are examples, not a price list.

`projectLimitMicrousd` is the spending cap of the project. `limitMicrousd` is the most that one card may use.

- The cap covers all cards of the project together, for the whole life of the project. It does not reset.
- Money that running attempts hold counts too. Each attempt holds `retryPolicy.reservationMicrousd` until it ends, so the cap also limits how many cards run at once.
- When the cap does not cover another attempt, the start fails at once and the card says so. Running attempts keep the money they already hold.
- To raise or lower the cap or the card limit, change the entry and restart the server. Cards that already have a budget follow the new values.

To fund one run only, leave out `projectLimitMicrousd` and set both `logicalTurnId` (`factory-kickoff:<start id>`) and `workItemId`. A run with an entry of its own uses only that entry. The cap of its project still applies if the project has one. The `limitMicrousd` of such an entry cannot change once the card has a budget.

Rules the server checks:

- Money is in micro-USD. One USD is 1,000,000 micro-USD.
- `limitMicrousd` and `perCallMaxMicrousd` must be above zero. `perCallMaxMicrousd` must not exceed `limitMicrousd`.
- `retryPolicy.reservationMicrousd` must be at least `perCallMaxMicrousd` and at most `limitMicrousd`. It is the budget for each attempt, including the first.
- `retryPolicy.generationCap` limits the attempts of one start that called a provider. An attempt that ended before any call does not count.
- An automatic retry gets its own grant. Calls of the earlier attempt with an unknown charge stay reserved, so `limitMicrousd` must cover them and the new grant. If the cap or the budget does not allow another attempt, the start fails at once and the card says why.
- The server refuses to start when the policy cannot be used. The message begins with `SCARLETT_FUNDING_POLICY cannot be used`.
- `credentialScope` must be `system`, `user` or `environment`.
- `owner` and `endpoint` are optional.
- Unknown keys are refused.

### Prices

`pricing` is optional. Without it, every call keeps its full reservation until an operator settles it. With it, the server computes each charge from the tokens the provider reports.

- All four prices are required, in micro-USD per million tokens. The maximum is 10,000,000,000. Use 0 for a free class or a local model.
- The cached input price applies to cached input tokens. If an OpenAI-compatible provider does not report cached input tokens, all input of that call is billed at the higher of the two input prices. The recorded charge is then an upper bound, and the call's `settled_reason` says so.
- The cache-write price applies to cache writes. Set it to 0 only if the provider has no cache-write fee. A gateway that charges one without reporting the count is under-billed.
- `reportedModels` lists other model names the provider may report for this entry, such as the dated snapshot behind an alias. Names that are not listed are not priced. `"*"` prices every name with this entry, for a router that picks the model. If the router picks a dearer model than these prices, the call counts as cheaper than it was and the spending limits do not catch it, so use the prices of the dearest model it can pick.

A charge stays unknown, and the call stays held, in these cases:

- The provider's reported total is not input plus output.
- A counter that has a price was not reported. A missing cached count alone does not matter here.

Failures settle like this:

- A 4xx response settles at 0. This includes 408 and 499, where a provider could in principle have done work.
- A 5xx response, a transport error or an interrupted call keeps the full reservation until an operator settles it.

### Settle calls by hand

List the unsettled calls:

```bash
set -a; . <(grep '^DATABASE_URL=' ~/.config/scarlett/native.env); set +a
~/.local/lib/scarlett-native/current/scarlett-native fleet-control --schema public funding-unsettled
```

Settle one call at its exact charge. The `--confirm` text must match the ticket and the amount exactly:

```bash
~/.local/lib/scarlett-native/current/scarlett-native fleet-control --schema public funding-settle \
  --ticket ID --amount-microusd N --reason "provider invoice 2026-12" \
  --confirm "SETTLE FUNDING TICKET ID AT N MICROUSD"
```

If a call really cost more than its reservation R, charge R and record the true cost T. Only an overrun is accepted this way:

```bash
~/.local/lib/scarlett-native/current/scarlett-native fleet-control --schema public funding-settle \
  --ticket ID --amount-microusd R --true-amount-microusd T --reason "provider invoice" \
  --confirm "SETTLE FUNDING TICKET ID AT R MICROUSD OF TRUE COST T"
```

`funding-unsettled` keeps listing overruns. The work item's recorded spend is too low by T minus R until the overrun is settled.

### Without a policy

Without `SCARLETT_FUNDING_POLICY`, Fleet work-item dispatch is refused. Any other work-item run needs an unused manual-run consent for each attempt. This check applies to work-item dispatch only. This guide found no budget check for other turns.

### Existing policies

Existing policies have no `pricing`. Successful calls therefore settle only after an operator adds prices. Add `pricing` to each entry before you rely on the budget.

## 6. Start

If the service must run when you are logged out, enable lingering once:

```bash
sudo loginctl enable-linger "$USER"
```

Start the server:

```bash
systemctl --user enable --now scarlett-native.service
```

The verifier unit starts with the server when the verifier setup is done (section 4). It is `PartOf` the server, so `systemctl --user stop scarlett-native.service` stops it too.

The first start may run a database upgrade. Read section 12 before you start a database from an older release.

Agent turns need two settings in `native.env`: `SCARLETT_TURN_PROVIDER_URL` and `SCARLETT_TURN_MODEL`. Without both, no turn runs. Add `SCARLETT_TURN_PROVIDER_KEY` only if the provider needs one. The sandbox worktree and temp settings are described in the example file.

If people reach the server through a public hostname or a reverse proxy, set `SCARLETT_PUBLIC_URL` in `native.env` to that origin, for example `https://scarlett.example.com`. Sign-in redirects and A2A agent cards then use it. Without it, the server only trusts a loopback `Host` such as `localhost:4111`. For any other `Host` it sends relative links, because a client can put anything in that header.

### Built-in model router

The server can pick a model for each turn itself. It compares the models for sale on Surplus by benchmark score, speed and price, and tries another seller when one fails. To turn it on in `native.env`:

1. Set `SCARLETT_ROUTER_LISTEN=127.0.0.1:11410`. Any free loopback port works, but it must be fixed.
2. Remove `SCARLETT_TURN_PROVIDER_URL`. The server does not start if it names another address.
3. Set `SCARLETT_TURN_PROVIDER_KEY` to a Surplus key.
4. Remove `SCARLETT_TURN_MODEL`. The default is `auto`. `only/MODEL` keeps turns on one model.
5. If you use a funding policy, change the `endpoint` of each turn route to `http://127.0.0.1:11410/v1`. Other endpoints are refused.
6. Restart the server.

Sellers on Surplus are third parties. They can read every prompt and the code in it, and they can return harmful tool calls. Do not turn the router on for code that must stay private.

`SCARLETT_ROUTER_LOCAL=true` also uses the model servers on `127.0.0.1:11000` and `127.0.0.1:11001`. The Sol validator keeps its own `SCARLETT_SOL_PROVIDER_URL`.

`curl http://127.0.0.1:11410/status` shows the current markets and recent routes. Benchmark scores are cached in `~/.cache/scarlett/model-router`.

Systemd limits:

- systemd allows the server 630 seconds to become ready, so that a first upgrade can finish. If the server exits before that, the start fails at once.
- The server restarts 30 seconds after a failure.
- A server that starts 80 times within 3 hours stays stopped. A server that cannot start reaches this after 40 to 80 minutes, so a database outage of 30 minutes does not stop it. A server that hangs without exiting is stopped after 630 seconds and tried again without end.
- For the verifier the limit is 120 starts within 3 hours. Every restart of the server counts as a start for it too.
- Every start counts, including manual starts and deploys. When systemd refuses a start with `start-limit-hit`, fix the cause. Then reset all units and start again:

  ```bash
  systemctl --user reset-failed 'scarlett-native*'
  systemctl --user start scarlett-native.service
  ```

## 7. Check

```bash
systemctl --user status scarlett-native scarlett-native-verifier
curl --fail http://127.0.0.1:4112/health
curl --fail http://127.0.0.1:4112/ready
curl --fail --silent --show-error http://127.0.0.1:4112/web/config/models | jq -e '.models | type == "array"'
```

`/ready` returns `"dispatch_paused": true` or `false`. The status code does not change when dispatch is paused.

A ready server does not prove that a model answers. Check the model catalog separately, as the last command does.

### Goals

The Operations page shows each project's goals and their current value. Set `SCARLETT_GOALS_FILE` in `native.env` to a file like this, then restart the server once. Later edits to the file show on the next page load.

```json
{"objectives": [{
  "id": "aws-inventory-publish",
  "factory_project_id": "00000000-0000-4000-8000-000000000000",
  "title": "AWS Inventory cards reach a verified publish without manual help",
  "since": "2026-12-24T00:00:00Z",
  "key_results": [{"id": "aws-inventory-publish-kr1", "metric": "cards_published_unaided", "target_percent": 80}]
}]}
```

- A project has at most five objectives. Every id is unique in the file. An invalid file shows its error on the page and changes nothing else.
- `cards_published_unaided` is the share of started cards that reached a verified publish with no human action on the card after its first run began. Approving, retrying, moving and editing a card all count as help. Messages in the card's chat are not detected.
- A card that is still running, failed or lost counts as not published.
- Publishes are recorded from the release that added this page section. Set `since` to that time or later. Cards that started earlier are not counted.
- If the server dies between a push and its database write, that publish is not recorded. The log line `a verified publish was not recorded` covers a failed write, not a crash.

## 8. Pause and resume

Dispatch pause. Create the file to stop new factory runs. Remove it to resume.

```bash
touch /absolute/path/to/dispatch.pause      # pause
rm /absolute/path/to/dispatch.pause         # resume
```

Set `SCARLETT_DISPATCH_PAUSE_FILE` to the same absolute path in `native.env`, then restart the server. The path must be absolute. A relative or empty value stops startup.

While the file exists:

- No new factory run starts. That includes manual starts, route-again filing and GitLab-triggered replies. They wait.
- Running work continues. So do lease renewal, and settling or recovering runs that already executed.
- If the path cannot be checked, work is held and the reason is logged.
- After you remove the file, claims resume within about one second. Held GitLab notifications resume within about a minute, each one on its own.
- A merge-request comment that was held is delivered even if its card changed meanwhile. If the card's run or branch is gone, the comment's decision fails with a message on the card, and you can retry it after you start the work again. A completion check that no longer fits the card is dropped with a log line.

The dispatch pause does not cover schedules, scheduled agents, managed dataset runs, experiment scoring, or anything sent in a chat or through the API. Those can still call models while dispatch is paused.

Fleet400 intake. This is a separate switch. It stops Fleet400 intake and is not the dispatch pause file:

```bash
~/.local/lib/scarlett-native/current/scarlett-native fleet-control --schema public pause \
  --reason "operator pause" --confirm "PAUSE FLEET400 GLOBAL"
~/.local/lib/scarlett-native/current/scarlett-native fleet-control --schema public resume \
  --reason "operator resume" --confirm "RESUME FLEET400 GLOBAL"
```

Run it with `DATABASE_URL` set, as in section 5.

## 9. Stop a run

Use the card's **Stop run** button. It appears while the session has a live run. It calls `POST /api/agent-controller/code/sessions/{session}/abort`. You can call that route yourself.

After you stop a run:

- The run closes with no known outcome. It is not recorded as interrupted, because the provider may already have charged for it. Check the card's decision and the funding ticket.
- A card can then be moved. A move into a resting or terminal stage cancels a start that is still queued, and one whose worker died before its run opened. The start's unused budget is free again at once.
- A move while a run is open answers `409 work_item_run_active`. Stop the run or wait for it to finish.
- Stop does nothing in the short window after a worker claims a start and before the turn registers. The move answers 409. Press Stop again.
- If the server dies during a run, the card answers 409 until the restarted dispatcher reclaims the start and closes the run.
- Restarting the server ends any run that waits for a tool approval. Send the message again.
- A run that ends with an error gives its fleet capacity back. You can retry the card at once.
- A turn keeps its fleet capacity only when the server died during it. Release it by hand, as below.

### Release a held turn

List the turns that still hold capacity after their lease expired. Set `DATABASE_URL` first, as in section 5:

```bash
~/.local/lib/scarlett-native/current/scarlett-native fleet-control --schema public held-turns
```

First check that the provider no longer runs the turn. If it does, releasing the turn lets more work start than the fleet limit allows. Then release it. The `--confirm` text must match the turn and the generation exactly:

```bash
~/.local/lib/scarlett-native/current/scarlett-native fleet-control --schema public release-turn \
  --turn ID --generation N --reason "provider shows no run" \
  --confirm "RELEASE FLEET TURN ID GENERATION N"
```

The command refuses a turn whose lease is still live. It frees capacity only. Settle the provider call's charge as in section 5.

### Move a card after a stop

Only a card in a resting stage can be moved into a working stage by hand. A canceled or done card can be reopened to the resting stages its board declares. Moving or canceling a card does not change a linked outside issue. Close that issue yourself.

API retries:

- Send a new `runId` for each new agent `generate` or `stream` request. Repeating a used one returns 409 and never calls the model again. This holds even when the first attempt failed.
- A workflow start works once per run. A finished run answers 409.
- For a memory thread clone, send a `newThreadId` if you may retry. Without it, a retry and a deliberate second clone look the same.
- The stored answer is not replayed. A client that lost a response cannot fetch it with the same `runId`.

## 10. Logs

The server writes its log to stderr. The journal keeps it.

```bash
journalctl --user -u scarlett-native -f
journalctl --user -u scarlett-native-verifier
```

Set the log filter with `SCARLETT_LOG` in `native.env`, then restart the server. Examples: `info`, or `dev=debug,scarlett_runtime=debug,info`. The server's own target is `dev`.

- Unset, blank, invalid or non-UTF-8 means `info`. The last two also print one line about it.
- Set the variable in the process environment, as the unit does through `native.env`. Setting it only in a `.env` file is not enough.
- Dependencies that can log provider replies, headers, URLs or connection strings stay limited under every filter, `trace` included.
- Naming one of those dependencies lifts its limit. `rig_core=warn` prints raw provider errors, which can contain keys or prompts. Do not share such a log.
- The turn log keeps a fixed failure `kind`. Where they apply it adds the HTTP `status`, the PostgreSQL `sqlstate`, and `transport`: DNS, TLS, refused, reset, timed out or unreachable. It does not keep the provider's or the database's text.

## 11. Backup and restore

Backups cover the database only. They do not run on a schedule. This guide does not set one up.

Back up:

```bash
mkdir -m 700 ~/scarlett-backups
scripts/backup-native.sh ~/scarlett-backups
```

The script takes `DATABASE_URL` from `--env-file FILE`, then from the environment, then from `~/.config/scarlett/native.env`. The backup directory must belong to you and must be closed to other users. The script writes a `.dump` file and a `.dump.sha256` file. Keep them together. It reads every row back before it reports success.

The backup does not contain:

- `FACTORY_CREDENTIAL_ENCRYPTION_KEY`. Without that key the stored credentials cannot be read after a restore. Keep a copy of the key elsewhere.
- `native.env`, `verifier.pk8`, `verifier.pub` and `policy.json`.
- Files outside the database, such as those under `~/.local/state/scarlett/` and the sandbox directory under `~/.scarlettcode/`.

Restore into an empty database:

1. Stop the server: `systemctl --user stop scarlett-native.service`.
2. Create the target database and, as a PostgreSQL administrator, install the extension in it: `CREATE EXTENSION vector;`. The restore script says so if it is missing.
3. Run the restore. Use the client tools from section 1 on `PATH`:

   ```bash
   scripts/restore-native.sh [--env-file FILE] FILE.dump
   ```

   The restore refuses a target that is not empty and refuses while other sessions are connected. `--replace-existing-data` deletes everything in the target first, except installed extensions. That deletes data. Use it only when you mean to replace the target.

The database owner can restore. No superuser is needed for that step.

Test a restore into a scratch database before you rely on a backup.

## 12. Upgrade from an old mastra_* database

Use this section when the database still has `mastra_*` tables from an older release. The first start of the new release renames them and rewrites stored values. The steps below change data. Do each one in order.

1. Stop the old server: `systemctl --user stop scarlett-native.service`.
2. Back up: `scripts/backup-native.sh ~/scarlett-backups`. Keep the file until the upgrade is verified.
3. Move the session checkouts. Earlier versions kept them in `~/.mastracode/web/sandboxes`. The new release reads `~/.scarlettcode/web/sandboxes`. Either move the directory:

   ```bash
   mkdir -p ~/.scarlettcode/web
   mv ~/.mastracode/web/sandboxes ~/.scarlettcode/web/sandboxes
   ```

   or keep the old location and set `SCARLETTCODE_LOCAL_SANDBOX_ROOT=/home/<you>/.mastracode/web/sandboxes` in `native.env`. Uncommitted work in those checkouts is not lost. Without one of these steps it is not found.
4. Stage and activate the new release (section 3). Keep the same `native.env`.
5. Start the server (section 6).

What the first start does:

- It runs the schema upgrade in one transaction. If it refuses or fails, nothing changed, and the message says what to do.
- It renames old keys and values inside stored rows. On the 2-core test machine it rewrote about 15,000 rows a second. Time grows with the rows rewritten. A database of 580,000 rows took 46 seconds. A database with 200,000 runs and 200,000 messages took 40 seconds.
- The systemd start allows 630 seconds. At the test rate that is roughly nine million rows. Above that, the unit stops the start and rolls the upgrade back, and the next attempt fails the same way. For a larger database, run the first start by hand:

  ```bash
  systemctl --user stop scarlett-native.service
  ```

  Start the binary yourself from `~/.local/lib/scarlett-native/current` with the same environment as the unit. The unit's `Environment=` lines are in `deploy/systemd/scarlett-native.service`. Replace `%h` with your home directory and `%t` with `$XDG_RUNTIME_DIR`. Create `$XDG_RUNTIME_DIR/scarlett-native` with mode 0700, because the unit would create it. Load `native.env` too. Wait until `curl --fail http://127.0.0.1:4112/ready` succeeds. Then stop the process and start the unit again.

Things to check after the upgrade:

- Saved model choices that begin with `mastra/` belonged to the removed gateway. Choose another model for those threads, agents and projects.
- The server does not rewrite model ids that begin with `mastracode/`. Choose another model for any that remain.
- The server reads `.scarlettcode/database.json` in a checkout. It no longer reads `.mastracode/database.json`. Rename the file in any checkout that uses it.
- A database role whose schema has rows in the wrong place stops the server. The message says `rows that belong in schema public are in schema scarlett`. Recover this way: take a backup, copy the rows of each named table into the public table of the same name, empty the copy in schema `scarlett`, then start again.
- An unknown ledger row, or a database that a newer release wrote, makes the server exit with a message. Do not force it. Keep the backup.

Do not start a server from before this upgrade on the upgraded database. That server does not know the upgrade ledger, so nothing stops it from starting.

## 13. Rollback

Rollback changes only the program files. It does not change the database. The installer's fresh-backup check applies to forward activation, not `--rollback`: after restoring the pre-upgrade backup, the older dump is expected and should not block the final rollback step.

Use the rollback command only when no database upgrade has run, or after you restore the pre-upgrade backup. Rollback needs two installed releases and an existing `native.env`:

```bash
systemctl --user stop scarlett-native.service
scripts/install-service.sh --rollback
systemctl --user daemon-reload
```

Rollback swaps `current` and `previous`. It does not start anything.

Releases from before the pause file ignore `SCARLETT_DISPATCH_PAUSE_FILE`. After a rollback to one of them, a pause no longer holds anything. The old server claims work and calls models. If you paused for a reason, do not start the old server. Stop it and keep it from starting at the next login:

```bash
systemctl --user disable --now scarlett-native.service
```

Enable and start it again only when that work may run.

After an upgrade of the database, roll back in this order:

1. Stop the server and its units.
2. Restore the pre-upgrade backup into the database with `--replace-existing-data`. Changes made after the backup are lost.
3. Run the rollback command above.
4. Start the server, unless you paused it for a reason. See above.

Before you roll back to a release without the verifier, stop the verifier. That release removes the verifier's unit link and keeps the keys. Publishing then fails with `Missing independent tree receipt`. Return to a release that has the verifier to publish again.

## 14. Known limits

These limits affect safety or money. Read them before you start a run.

Status and scope:

- Scarlett is not production-ready. The route and UI gap ledgers list what is missing.
- Use one dedicated machine. The README warning about local sandboxes applies: agent commands run as the server user, with its files and its network.
- Only one server process should use a database. Model choices are cached per process. A second process does not see a change until it restarts.

Money:

- With no `pricing`, a successful call keeps its full reservation until an operator settles it.
- A 4xx response settles at 0, including 408 and 499. The provider may have done work.
- A 5xx response, a transport error and an interrupted call keep the full reservation until an operator settles them.
- There is one cache-write price per entry. Anthropic's 5-minute and 1-hour cache writes are not told apart.
- Service tiers and hosted-tool fees are not priced.
- A reported total that is not input plus output makes the charge unknown.
- A stopped run has no known outcome. The provider may have charged for it.
- Without a funding policy, Fleet dispatch is refused. Other work-item runs need a consent for each attempt. This guide found no budget check for other turns.

Sandbox:

- Limits are checked when a job is created, not at server start.
- The memory limit is per process, not per job. Total memory is capped only by the unit's `MemoryMax`, which is 80% for the server and 70% for the verifier.
- Disk use of a job's scratch and target directories is not limited.
- Repository setup commands run on the host, through `workspace_sandbox/local_command.rs`. They have no limits.
- When a job runs out of memory, the kernel kills a process inside it. Jobs share one out-of-memory counter. If one job is killed while another loses a process to an unrelated kill, both are reported as `resource_limit`.
- A job can lower its own protection score back to 0. The protection shields the server from ordinary builds, not from hostile code.
- The sandbox limits were measured on kernel 6.18. Earlier kernels were not tested.

Verifier and publishing:

- A receipt proves that the pinned tests passed for this tree. It is not proof against hostile code. Review the diff before you merge.
- By default the verifier and the server run as one OS user, so the signing key is readable by anything that runs as that user. A separate account closes the gap.
- The verifier's build cache has no eviction. Each tree can add up to 2 GB.
- The early check on the server is best effort. The verifier decides.
- Tests inside `src/` are matched by name only.

Agents and dispatch:

- The dispatch pause does not cover schedules, scheduled agents, dataset runs, or work sent in a chat or through the API.
- Stop does nothing in the short window after a worker claims a start. Press Stop again.
- A restart ends any run that waits for a tool approval.
- If the server dies during a run, the card answers 409 until the dispatcher reclaims the start.
- Stage messages already stuck in the queue from before the latest change are not cleaned up.

Data and upgrades:

- The upgrade rewrites rows in the database. Time grows with the number of rows rewritten. The systemd start allows 630 seconds.
- The database dump does not contain the encryption key, the configuration files or the verifier keys.
- Restoring with `--replace-existing-data` deletes data in the target. Changes after a backup are lost on rollback.
- Model ids beginning with `mastra/` do not work after the upgrade. Choose another model.
- A server from before the upgrade does not know the upgrade ledger and will start on the upgraded database. Do not run one.
- A value in a row can keep an old name where the server cannot rewrite it. The server reads a few of these names as fallbacks.

Logs:

- Provider and database error text is not kept for the operator. Only a fixed failure kind and codes are logged.
- A filter that names a dependency lifts its limit. `rig_core=warn` prints raw provider errors.

Release gate:

- The gate does not run `cargo fmt --check` or clippy. `cargo fmt --check` fails today.
- Most older `ignored` PostgreSQL tests are not part of the gate. See section 2.

Systemd:

- Each service has a start limit. A service that reached it stays stopped until you reset it. See section 6.
- The memory and pids controllers must be delegated to the user manager, or the unit limits do nothing.
- The memory and task limits have not been tested on a real systemd in this project.
