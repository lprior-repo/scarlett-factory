---
name: disk-cleanup
description: Audit disk use and perform bounded daily cleanup on Lewis's Omarchy Linux system. Use for disk pressure, cleanup candidates, Rust build targets, or stale cache directories; preserve personal files, Steam, LLM models, and live data stores.
metadata:
  short-description: Bounded daily disk audit and cleanup
---

# Disk cleanup

Use this skill for disk pressure and Rust agent-workspace cleanup on Lewis's Omarchy system. The 2 TB NVMe normally carries about **500 GB total used** when no coding agents are running. For a manual cleanup, aim to reclaim **500–750 GB of actual filesystem space** if eligible data allows. When the safe candidates can't reach that goal, report the shortfall and what is holding the space. Don't widen into protected data to make up the difference.

**Every cleanup cutoff is 12 hours.** Lewis's standing policy: any Git/JJ linked worktree or Cargo target build anywhere under `$HOME` or `/cache` that hasn't been modified in the past 12 hours is deleted entirely, including dirty, untracked and unmerged work. Do not substitute a 1-day cutoff.

## Keep rules

- Never modify `~/Documents` or `~/Downloads`. They are personal files. Report directories and individual files over 3 GiB only.
- Preserve Steam games and all configured LLM/model stores. Check configured model paths and running model services rather than guessing from directory names.
- Preserve primary repository checkouts, project `var/` data, databases, backups, snapshots, receipts, evidence, and fuzz corpora unless the user identifies a specific item for cleanup and its ownership and references have been checked. Linked worktrees, JJ workspaces and Cargo targets are not protected by this rule; the 12-hour policy covers them.
- Never stop model or data services, delete a live database, or discard paused invocation history as part of routine cleanup.
- Do not empty Trash unless the user explicitly asks. Moving files there does not reclaim disk space until Trash is emptied.

## Automatic cleanup

`target-reaper-sweep.timer` runs `target-reaper-sweep.service` hourly. It performs one 12-hour pass over:

- conventional `target/` directories under `$HOME`;
- named `CARGO_TARGET_DIR` outputs in `~/.cache/awsinv-tgt` (via `--target-pool`, which reviews only immediate children carrying Cargo markers, never logs or checkouts beside them);
- every Git linked worktree and JJ workspace under `$HOME` and `/cache` (`--discard-stale-workspaces`), plus stale registrations and cold clones in `~/src/isoloated`;
- stale `~/.cache` and `/cache` entries, `/cache/sccache` files and generated fuzz/mutants artifacts.

Primary checkouts, protected names, active processes, held Cargo locks and anything modified within 12 hours are retained. A repository or worktree that can't be read is skipped with a `[SKIP] … (review failed: …)` line rather than aborting the run. `aws-inventory-agent-cache.timer` also prunes cold `debug/incremental` trees hourly. Output goes to `~/.local/state/target-reaper/sweep.log`. When disk pressure returns, check that log and `systemctl --user status target-reaper-sweep.service` before you do anything manual.

## Manual workflow

1. Check actual filesystem use with `df -hT`. On Btrfs, also inspect `btrfs filesystem usage -T /`. Logical directory totals from `dust` can count shared extents more than once; use filesystem-level numbers for actual used/free space.
2. Use `dust` to rank disk usage. Include `/cache` when it exists. It held 112 GiB (100 GiB sccache, 12 GiB cargo-shared) at the last audit:

   ```sh
   roots=("$PWD" "$HOME/.cache"); [[ -d /cache ]] && roots+=(/cache)
   dust -x -d 1 -n 20 -r -p -c -P -b -w 240 --print-errors "${roots[@]}"
   dust -x -d 2 -n 20 -r -p -c -P -b -w 240 --print-errors "$candidate"
   dust -x -F -n 20 -r -p -c -P -b -w 240 --print-errors "$candidate"
   ```

   `-x` stays on the starting filesystem; `-d` and `-n` limit the display, not the scan. Use `-X "$protected_path"` to skip a known protected tree. Don't add parent and child totals; they overlap. On Btrfs, run `btrfs filesystem du -s -- <paths>` on top candidates to separate exclusive from shared extents.

   `~/.cache/awsinv-tgt` mixes named Cargo outputs, linked worktrees (`wt/`), emulator source checkouts and seed-run logs. Reap it with `--target-pool` and `--worktree-root`, never as one cache entry. The `aws-inventory` binary inventories AWS resources, not local disk.

   Keep `~/Documents` and `~/Downloads` read-only. If relevant, use `dust -x -D -z 3221225473` and `dust -x -F -z 3221225473` on those roots and report only directories and files over 3 GiB.
3. Preview the same scope the timer runs, with `--list` in place of `--execute`:

   ```sh
   target-reaper --allow-unverified-processes --root ~ --target-pool ~/.cache/awsinv-tgt \
     --worktree-root ~ --worktree-root /cache --discard-stale-workspaces --prune-missing-worktrees \
     --allow-generated-worktree-cache --clone-root ~/src/isoloated --cache-root ~/.cache --cache-root /cache \
     --discard-cache-prefix vb- --discard-cache-prefix athletic- --prune-root /cache/sccache --artifact-root ~ \
     --age-hours 12 --min-size 0 --lock-path /run/user/1000/target-reaper-sweep.lock --list
   ```

   Add another `--target-pool` for any other directory of named `CARGO_TARGET_DIR` outputs. A failed preview is not approval to delete anything; fix the cause.
4. Execute by starting the service (`systemctl --user start target-reaper-sweep.service`) or by rerunning the reviewed command with `--execute`. Don't lower the 12-hour cutoff. Recheck `df` between batches; stop at the goal or when no eligible candidates remain.
5. For anything outside worktrees, targets and stale caches, inspect the contents, owning process, project references and relevant runbooks first. For Fjall/Restate/census stores, follow the repository's lifecycle and cold-backup procedures. If more than one active store/run exists, report the evidence and ask which one to retain.
6. Verify with `df -hT`. Report removed paths, the tool-reported total, actual before/after free space and any shortfall against the 500–750 GB goal. Rank the remaining large items by size, with why each was kept. Reclamation can lag while processes hold deleted files open.

## Commands and cautions

- CLI: `~/.local/bin/target-reaper`, built from `~/src/target-reaper` (`cargo build --release`, then `cp -f target/release/target-reaper ~/.local/bin/`). Reinstall after every reaper change; the units call `~/src/target-reaper/target/release/target-reaper` directly.
- Agent builds: AWS Inventory and its local agent-pool Cargo configs set `incremental = false`; pass `CARGO_INCREMENTAL=0` for agent builds launched from unrelated checkouts.
- Do not use broad `rm -rf`, `sudo` cleanup, package-manager purges, or process termination for routine cleanup.
- A cache name alone does not prove that its contents are disposable. Honor the helper's protected paths and names.
