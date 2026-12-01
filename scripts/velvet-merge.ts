/**
 * Merges velvet-ballistics pull requests into main once Luna approves them.
 *
 *   node scripts/velvet-merge.ts merge          # loop forever (systemd unit)
 *   node scripts/velvet-merge.ts merge --once   # one pass
 *
 * A pull request qualifies when a lane card's review verdict is `approve` for the head
 * Factory recorded, and GitHub still shows that head open against main. Each pass merges
 * at most one: in an isolated colocated Git+JJ worktree it merges the approved head onto
 * the latest main, runs `moon ci` (the repository's canonical gate), and pushes main
 * without force. GitHub then marks the pull request merged, Factory's reconcile sweep
 * settles the card, and the feeder closes the bead. A head that conflicts, or fails the
 * gate while main itself passes it, is reported on its pull request once and not tried
 * again until it changes. A head that fails while main is red is not blamed: it waits
 * for main to move, since the failure may be main's own.
 */

import { execFile } from 'node:child_process';
import { mkdir, readFile, stat, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { promisify } from 'node:util';

const exec = promisify(execFile);

const FACTORY = process.env.FACTORY_URL ?? 'http://127.0.0.1:4111';
const REPOSITORY = 'lprior-repo/velvet-ballistics';
const COORDINATION = join(homedir(), 'src', 'velvet-ballistics');
// Short path: tests bind unix sockets under TMPDIR, and a socket path must fit SUN_LEN (108).
const WORKSPACE = join(homedir(), 'src', 'isoloated', 'vb-automerge');
const SCRATCH = join(WORKSPACE, 'target', 't');
const STATE_FILE = join(homedir(), '.local', 'state', 'scarlett', 'velvet-merge.json');
const LANE_PROJECTS = ['25f2524e-439f-4a78-b524-c13801228534', '21db83eb-7ae8-4284-a973-e454bb48c0ef'];
const TICK_MS = 300_000;
const HTTP_TIMEOUT_MS = 60_000;
const GATE_TIMEOUT_MS = 4 * 60 * 60_000;
const REPORT_TAIL = 60;

interface Card {
  id: string;
  title: string;
  stages: string[];
  metadata?: {
    openPullRequestNumber?: number;
    pullRequestHeadSha?: string;
    reviewVerdict?: string;
    reviewedHeadSha?: string;
    /** The pull request the verdict covers; a card can move on to another. */
    reviewedPullRequestNumber?: number;
  };
}

interface PullRequest {
  state: string;
  headRefOid: string;
  headRefName: string;
  baseRefName: string;
}

interface MergeState {
  /** Heads not to try again, keyed `#<number>@<sha>`, with why. */
  refused: Record<string, string>;
  /** Heads that failed the gate while main was red, with the main they failed on. */
  deferred: Record<string, string>;
  /** Whether main at `sha` passes `moon ci` on its own. */
  main?: { sha: string; green: boolean };
}

function log(message: string): void {
  console.log(`${new Date().toISOString()} ${message}`);
}

async function run(cmd: string, args: string[], cwd: string, timeout = 600_000): Promise<string> {
  const { stdout } = await exec(cmd, args, {
    cwd,
    timeout,
    maxBuffer: 256 * 1024 * 1024,
    env: { ...process.env, TMPDIR: SCRATCH },
  });
  return stdout.trim();
}

async function loadState(): Promise<MergeState> {
  try {
    return { refused: {}, deferred: {}, ...(JSON.parse(await readFile(STATE_FILE, 'utf8')) as Partial<MergeState>) };
  } catch {
    return { refused: {}, deferred: {} };
  }
}

async function saveState(state: MergeState): Promise<void> {
  await mkdir(dirname(STATE_FILE), { recursive: true });
  await writeFile(STATE_FILE, `${JSON.stringify(state, null, 2)}\n`);
}

/** Cards whose recorded verdict approves the head Factory last saw on their pull request. */
async function approvedCards(): Promise<Card[]> {
  const approved: Card[] = [];
  for (const projectId of LANE_PROJECTS) {
    const response = await fetch(`${FACTORY}/web/factory/projects/${projectId}/work-items`, {
      signal: AbortSignal.timeout(HTTP_TIMEOUT_MS),
    });
    if (!response.ok) throw new Error(`work items of ${projectId} -> ${response.status}`);
    const { workItems } = (await response.json()) as { workItems: Card[] };
    for (const card of workItems) {
      const meta = card.metadata;
      if (
        meta?.reviewVerdict === 'approve' &&
        typeof meta.openPullRequestNumber === 'number' &&
        meta.reviewedPullRequestNumber === meta.openPullRequestNumber &&
        typeof meta.reviewedHeadSha === 'string' &&
        meta.reviewedHeadSha.toLowerCase() === meta.pullRequestHeadSha?.toLowerCase() &&
        !card.stages.includes('done') &&
        !card.stages.includes('canceled')
      ) {
        approved.push(card);
      }
    }
  }
  return approved;
}

/** The isolated worktree, created on first use; Git and JJ must both resolve to it. */
async function workspace(): Promise<void> {
  try {
    await stat(join(WORKSPACE, '.git'));
  } catch {
    await run('git', ['fetch', 'origin', 'main'], COORDINATION);
    await run('git', ['worktree', 'add', '--detach', WORKSPACE, 'origin/main'], COORDINATION);
    await run('jj', ['git', 'init', '--colocate'], WORKSPACE);
  }
  const [gitRoot, jjRoot] = await Promise.all([
    run('git', ['rev-parse', '--show-toplevel'], WORKSPACE),
    run('jj', ['root'], WORKSPACE),
  ]);
  if (gitRoot !== WORKSPACE || jjRoot !== WORKSPACE) {
    throw new Error(`workspace roots differ: git ${gitRoot}, jj ${jjRoot}; expected ${WORKSPACE}`);
  }
  await mkdir(SCRATCH, { recursive: true });
}

async function comment(number: number, body: string): Promise<void> {
  await run('gh', ['pr', 'comment', String(number), '-R', REPOSITORY, '--body', body], WORKSPACE);
}

function tail(text: string): string {
  return text.split('\n').slice(-REPORT_TAIL).join('\n');
}

/** A failed command's captured output; `execFile` rejects with an error carrying it. */
function commandOutput(error: unknown): string {
  if (!error || typeof error !== 'object') return String(error);
  const stdout = 'stdout' in error && typeof error.stdout === 'string' ? error.stdout : '';
  const stderr = 'stderr' in error && typeof error.stderr === 'string' ? error.stderr : '';
  return `${stdout}\n${stderr}`.trim() || String(error);
}

type MergeOutcome =
  | { kind: 'merged' }
  | { kind: 'moved'; head: string }
  | { kind: 'conflict'; reason: string }
  | { kind: 'gate-failed'; reason: string; main: string };

const MAIN_REF = 'refs/remotes/origin/main';
const PULL_REF = 'refs/automerge/pull';

/** Checks out main as last fetched, with nothing left over from an earlier merge. */
async function checkoutMain(): Promise<string> {
  await run('git', ['checkout', '--detach', '--force', MAIN_REF], WORKSPACE);
  await run('git', ['clean', '-fdq', '-e', 'target/'], WORKSPACE);
  return (await run('git', ['rev-parse', 'HEAD'], WORKSPACE)).toLowerCase();
}

/** Merges one approved head onto main, gates it, and pushes. */
async function mergeOne(number: number, sha: string, branch: string): Promise<MergeOutcome> {
  // Explicit destinations: FETCH_HEAD would name only the first ref fetched.
  await run('git', ['fetch', 'origin', `+refs/heads/main:${MAIN_REF}`, `+refs/pull/${number}/head:${PULL_REF}`], WORKSPACE);
  const head = (await run('git', ['rev-parse', '--verify', `${PULL_REF}^{commit}`], WORKSPACE)).toLowerCase();
  if (head !== sha) return { kind: 'moved', head };
  const main = await checkoutMain();
  try {
    await run('git', ['merge', '--no-ff', '--no-edit', '-m', `Merge pull request #${number} from ${branch}`, sha], WORKSPACE);
  } catch (error) {
    await run('git', ['merge', '--abort'], WORKSPACE).catch(() => '');
    return { kind: 'conflict', reason: `conflicts with main:\n${tail(commandOutput(error))}` };
  }
  try {
    await run('moon', ['ci'], WORKSPACE, GATE_TIMEOUT_MS);
  } catch (error) {
    return { kind: 'gate-failed', reason: `fails \`moon ci\` merged onto main:\n${tail(commandOutput(error))}`, main };
  }
  // No force: if main moved during the gate the push is refused and the next pass merges again.
  await run('git', ['push', 'origin', 'HEAD:refs/heads/main'], WORKSPACE);
  return { kind: 'merged' };
}

/** Whether main at `sha` passes `moon ci` by itself; gated once per main. */
async function mainIsGreen(state: MergeState, sha: string): Promise<boolean> {
  if (state.main?.sha === sha) return state.main.green;
  if ((await checkoutMain()) !== sha) throw new Error(`main moved off ${sha.slice(0, 12)} before its own gate`);
  log(`main ${sha.slice(0, 12)}: running moon ci on main alone to judge the failure`);
  const green = await run('moon', ['ci'], WORKSPACE, GATE_TIMEOUT_MS).then(
    () => true,
    () => false,
  );
  state.main = { sha, green };
  await saveState(state);
  log(`main ${sha.slice(0, 12)}: ${green ? 'green' : 'red'}`);
  return green;
}

async function refuse(state: MergeState, key: string, number: number, sha: string, reason: string): Promise<void> {
  state.refused[key] = reason.split('\n')[0]!;
  await saveState(state);
  await comment(number, `Approved head ${sha.slice(0, 12)} was not merged: it ${reason.replace(/\n/, '\n\n```\n')}\n\`\`\`\nPush a fix to this branch; the new head is reviewed and merged again.`);
  log(`${key}: not merged, ${state.refused[key]}`);
}

async function pass(state: MergeState): Promise<void> {
  const approved = await approvedCards();
  if (approved.length === 0) return;
  const liveMain = (await run('git', ['ls-remote', 'origin', 'refs/heads/main'], COORDINATION)).split(/\s/)[0]!.toLowerCase();
  for (const card of approved) {
    const number = card.metadata!.openPullRequestNumber!;
    const sha = card.metadata!.reviewedHeadSha!.toLowerCase();
    const key = `#${number}@${sha}`;
    if (state.refused[key] || state.deferred[key] === liveMain) continue;
    const pr = JSON.parse(
      await run('gh', ['pr', 'view', String(number), '-R', REPOSITORY, '--json', 'state,headRefOid,headRefName,baseRefName'], COORDINATION),
    ) as PullRequest;
    if (pr.state !== 'OPEN' || pr.baseRefName !== 'main' || pr.headRefOid.toLowerCase() !== sha) continue;
    await workspace();
    log(`${key}: approved, merging onto main and running moon ci`);
    const outcome = await mergeOne(number, sha, pr.headRefName);
    if (outcome.kind === 'conflict') {
      await refuse(state, key, number, sha, outcome.reason);
    } else if (outcome.kind === 'gate-failed') {
      if (await mainIsGreen(state, outcome.main)) {
        await refuse(state, key, number, sha, outcome.reason);
      } else {
        state.deferred[key] = outcome.main;
        await saveState(state);
        log(`${key}: gate failed, but main ${outcome.main.slice(0, 12)} fails it too; retried once main moves`);
      }
    } else if (outcome.kind === 'moved') {
      log(`${key}: head moved to ${outcome.head.slice(0, 12)} before merging; waits for its review`);
    } else {
      log(`${key}: merged into main`);
    }
    return; // one gate per pass, so each gate runs on the main it pushes to
  }
}

async function main(): Promise<void> {
  const [command, flag] = process.argv.slice(2);
  if (command !== 'merge') {
    console.error('usage: node scripts/velvet-merge.ts merge [--once]');
    process.exit(2);
  }
  const state = await loadState();
  for (;;) {
    try {
      await pass(state);
    } catch (error) {
      log(`pass failed: ${(error as Error).stack ?? error}`);
      if (flag === '--once') process.exit(1);
    }
    if (flag === '--once') return;
    await sleep(TICK_MS);
  }
}

await main();
