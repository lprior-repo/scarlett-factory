/**
 * Keeps Scarlett's Factory busy on velvet-ballistics beads.
 *
 *   node scripts/velvet-factory.ts feed          # loop forever (systemd unit)
 *   node scripts/velvet-factory.ts feed --once   # one reconcile + dispatch pass
 *
 * Each lane is one Factory project on the same repository, pinned to one local GPU
 * model (Factory picks the work model per project); every lane reviews on the model
 * Scarlett's `contextModels.review` names. A pass:
 *   1. ensures every lane whose model is available exists, is linked to the
 *      repository with the JJ setup command, runs its Work board unattended, and
 *      files pull requests only on the card that authored them;
 *   2. settles finished cards: a merged pull request closes its bead, a canceled
 *      card releases its claim, a card done without a merge is flagged once;
 *   3. tends stalled cards: a failed run Factory can retry is retried once; a card whose
 *      run failed in a way Factory will not retry is parked, reported on its bead once,
 *      and holds no slot;
 *   4. tops each lane up to LANE_GPU_SLOTS cards in Planning/Building (the phases that
 *      run on the lane's GPU) and LANE_MAX_CARDS in flight, claiming each bead in the
 *      coordination checkout before its card exists.
 */

import { execFile } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { promisify } from 'node:util';

const exec = promisify(execFile);

const FACTORY = process.env.FACTORY_URL ?? 'http://127.0.0.1:4111';
const VELVET = join(homedir(), 'src', 'velvet-ballistics');
const STATE_FILE = join(homedir(), '.local', 'state', 'scarlett', 'velvet-feeder.json');
const BASE_PROJECT = '25f2524e-439f-4a78-b524-c13801228534';
const ACTOR = 'scarlett-factory';
const OWNER = 'Lewis';
// Each lane's model server answers one request at a time, so only the phases that run on
// it count against its slots; a card Luna reviews or that waits on a merge does not.
const GPU_STAGES = ['planning', 'execute'];
const ACTIVE_STAGES = ['planning', 'execute', 'review', 'pr-review'];
const LANE_GPU_SLOTS = 3;
const LANE_MAX_CARDS = 8;
// Parked cards past this many mean a fault a person must fix, so the lane takes no new beads.
const LANE_PARKED_MAX = 3;
// The decision list runs newest first, 50 a page; a card's newest decision is within this many pages.
const DECISION_PAGES = 10;
// Both lanes link the same repository, so the default pull request routes would file every pull
// request once per lane. A Factory-authored pull request joins the card that authored it without
// any route, so the lane that files pull requests (`filesPullRequests`) keeps these routes only for
// those no Factory card opened (`pullRequest.fromFactory` is false), and the other lane turns them off.
const PULL_REQUEST_ROUTES = ['Pull requests go to Review', 'Pull requests from outside authors wait in Intake'];
const NOT_FROM_FACTORY: RuleCondition = { field: 'pullRequest.fromFactory', operator: 'equals', value: false };
const TICK_MS = 120_000;
const HTTP_TIMEOUT_MS = 60_000;
const DESCRIPTION_MAX = 8000;
const BEAD_TAG = /^\[(vb-[a-z0-9.]+)\]/;
// Runs in the repository checkout at session start. AGENTS.md requires the Git
// and JJ roots to be the same isolated workspace.
const JJ_SETUP =
  'set -e; [ -d .jj ] || jj git init --colocate >/dev/null; test "$(jj root)" = "$(git rev-parse --show-toplevel)"';

interface Lane {
  key: string;
  name: string;
  model: RegExp;
  /** Files and reviews pull requests no Factory card opened. Exactly one lane does. */
  filesPullRequests: boolean;
}

const LANES: Lane[] = [
  { key: '5090', name: 'velvet-ballistics', model: /^local-5090\//, filesPullRequests: true },
  { key: '3090', name: 'velvet-ballistics · 3090', model: /^local-3090\//, filesPullRequests: false },
];

interface Bead {
  id: string;
  title: string;
  description?: string;
  priority: number;
  issue_type: string;
  status: string;
  assignee?: string;
  created_at: string;
}

interface CardRef {
  id: string;
  revision: number;
}

interface Card extends CardRef {
  title: string;
  stages: string[];
  /** When the card entered the stage it holds now, in epoch ms. */
  stageEnteredAt: number;
  mergedPullRequest?: string;
}

interface Decision {
  id: string;
  workItemId?: string;
  role?: string;
  status: string;
  canRetry?: boolean;
  failureCode?: string;
  lastError?: string;
  createdAt: string;
}

type Settled = 'closed' | 'released' | 'flagged';
interface FeederState {
  /** Keyed by card id. */
  settled: Record<string, Settled>;
  /** Failed decisions the feeder retried, keyed by decision id. */
  retried: Record<string, string>;
  /** Failed decisions reported on their bead as parked, keyed by decision id. */
  reported: Record<string, string>;
  /** A bead write has not reached DoltHub yet. */
  pushPending?: boolean;
}

/** A Factory API response outside 2xx; `status` tells a refusal from a transient fault. */
class FactoryHttpError extends Error {
  readonly status: number;
  constructor(message: string, status: number) {
    super(message);
    this.status = status;
  }
}

/** Timeout, too-early and rate-limit answers pass; other 4xx are Factory refusing the request. */
const TRANSIENT_STATUSES = new Set([408, 425, 429]);

function isRefusal(error: unknown): boolean {
  return error instanceof FactoryHttpError && error.status >= 400 && error.status < 500 && !TRANSIENT_STATUSES.has(error.status);
}

async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
  const response = await fetch(`${FACTORY}${path}`, {
    method,
    headers: body === undefined ? {} : { 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(HTTP_TIMEOUT_MS),
  });
  const text = await response.text();
  if (!response.ok) throw new FactoryHttpError(`${method} ${path} -> ${response.status}: ${text.slice(0, 500)}`, response.status);
  return (text ? JSON.parse(text) : {}) as T;
}

async function bd(...args: string[]): Promise<string> {
  const { stdout } = await exec('bd', ['--actor', ACTOR, ...args], { cwd: VELVET, maxBuffer: 64 * 1024 * 1024 });
  return stdout;
}

async function loadState(): Promise<FeederState> {
  const fresh: FeederState = { settled: {}, retried: {}, reported: {} };
  try {
    return { ...fresh, ...(JSON.parse(await readFile(STATE_FILE, 'utf8')) as Partial<FeederState>) };
  } catch {
    return fresh;
  }
}

async function saveState(state: FeederState): Promise<void> {
  await mkdir(dirname(STATE_FILE), { recursive: true });
  await writeFile(STATE_FILE, `${JSON.stringify(state, null, 2)}\n`);
}

function log(message: string): void {
  console.log(`${new Date().toISOString()} ${message}`);
}

// ── Lanes ────────────────────────────────────────────────────────────────────

interface Project {
  id: string;
  name: string;
  defaultModelId?: string | null;
}

interface Connection {
  id: string;
  integrationId: string;
  installationId: string;
  repositories?: { repositoryId: string }[];
}

interface BoardPhase {
  key: string;
  name?: string;
  description?: string | null;
  kind: string;
  autoStart?: boolean;
  runner?: { instructions?: string; goal?: { objective: string; maxRuns?: number } } | null;
  exitTool?: { id: string; autoApprove?: boolean; autoApproveWhen?: unknown } | null;
  [field: string]: unknown;
}
const PHASE_FIELDS = [
  'key',
  'name',
  'description',
  'kind',
  'runner',
  'nextPhases',
  'autoStart',
  'autoStartWhen',
  'exitTool',
  'tools',
  'outcomes',
];

// Lane runs loop Planning -> Building -> Review -> Building until the reviewer approves. Each
// goal's maxRuns is the round cap; 50 is the Factory's maximum, so the loop never ends early.
const WORK_MAX_RUNS = 50;

const PLANNER_INSTRUCTIONS =
  'Load rust-contract first: model the domain types, typestates, preconditions, postconditions, invariants and ' +
  'error taxonomy this bead needs. Then load test-planner and plan the unit, Given/When/Then, proptest and mutation ' +
  'tests that prove that contract. Load explore to map the files, APIs and risks. Add context skills only when the ' +
  'bead needs them: proof-planner then proof-plan-reviewer (Verus, Kani, Flux, Loom, fuzzing), async-rust-reviewer ' +
  '(tokio), fjall (storage), scott-ddd-refactor (DDD). Write the plan with EARS requirements, the contract, atomic ' +
  'phased tasks with acceptance criteria and verification commands, and the test plan. Do not run planner.nu or ' +
  'create beads. Submit the plan with submit_plan.';

const EXECUTE_INSTRUCTIONS =
  'Implement the approved contract to the standard review enforces: load functional-rust and holzman-rust. Load ' +
  'test-writer and write every test the plan names, each able to fail on a plausible bug. Add context skills only ' +
  'when the change needs them: async-rust-reviewer, proof-to-implementation then proof-writer, verus, kani, flux-rs, ' +
  'loom, miri, rust-fuzzer, fjall, moon-v2. Run every gate and verification command the plan names; follow AGENTS.md ' +
  'gates. No unwrap or panic in production code. Back from review with changes requested: fix every Blocking ' +
  'finding in the pull request review and push to the same branch. After opening or updating the pull request you ' +
  'must report outcome "review"; a run that ends without it leaves the card parked.';

const PLAN_OBJECTIVE =
  'The plan is done when its plan file is written and covers this card completely: the contract ' +
  '(preconditions, postconditions, invariants, error cases); EARS requirements, including at least one ' +
  'unwanted-behaviour requirement; the files to change and the change to each; a test plan with unit, ' +
  'Given/When/Then scenario and property tests where invariants apply, including a happy and an error path; ' +
  'acceptance criteria each mapped to a test or command; phased tasks, each atomic and independently ' +
  'verifiable; risks and assumptions. Continue while any of that is missing. Met once submit_plan has been ' +
  'called with that file.';

const REVIEW_INSTRUCTIONS =
  'Load functional-rust and holzman-rust (the code standard), test-reviewer (tests must catch plausible bugs, not ' +
  'restate the code) and black-hat-reviewer (parity with the approved contract, evidence for every claim). Add ' +
  'context skills when the change needs them: async-rust-reviewer, proof-reviewer or verus-reviewer. Review the ' +
  'pull request head against the approved plan and acceptance criteria; run the tests and mutate the changed logic ' +
  'at least once. Request changes for any unproven claim, a test a mutation survives, unwrap or panic in production ' +
  'code, or a failed gate. Record the verdict with factory_record_review_verdict on the head SHA you reviewed; that ' +
  'call is required before any outcome. Request changes: record it, then report outcome "changes" so the card ' +
  'returns to Building. Approve only when every check passes: record approve and report no outcome.';

const REVIEW_OBJECTIVE =
  'Done when this pull request head has been reviewed and factory_record_review_verdict has been called for ' +
  'that head SHA. Request changes: the card was reported to Building with the outcome changes. Approve: the ' +
  'verdict is approve and no outcome was reported. Continue while the verdict call is missing.';

const REVIEW_OUTCOMES = [
  { key: 'changes', label: 'Changes requested: back to Building', to: 'execute' },
  { key: 'rest', label: 'Needs a person before review can go on', to: 'intake' },
  { key: 'done', label: 'Merged or closed', to: 'done' },
  { key: 'cancel', label: 'Not worth reviewing', to: 'canceled' },
];

/** The Work board policy for one phase; other phases pass through unchanged. */
function workPolicy(phase: BoardPhase): BoardPhase {
  if (phase.key === 'planning' && phase.runner) {
    return {
      ...phase,
      runner: {
        ...phase.runner,
        instructions: PLANNER_INSTRUCTIONS,
        goal: { objective: PLAN_OBJECTIVE, maxRuns: WORK_MAX_RUNS },
      },
    };
  }
  if (phase.key === 'execute' && phase.runner) {
    const goal = phase.runner.goal;
    return {
      ...phase,
      runner: {
        ...phase.runner,
        instructions: EXECUTE_INSTRUCTIONS,
        ...(goal ? { goal: { ...goal, maxRuns: Math.max(goal.maxRuns ?? 0, WORK_MAX_RUNS) } } : {}),
      },
    };
  }
  if (phase.key === 'pr-review' && phase.runner) {
    return {
      ...phase,
      runner: {
        ...phase.runner,
        instructions: REVIEW_INSTRUCTIONS,
        goal: { objective: REVIEW_OBJECTIVE, maxRuns: WORK_MAX_RUNS },
      },
      outcomes: REVIEW_OUTCOMES,
    };
  }
  return phase;
}

/** The phase as the Work board should hold it: unattended, planned by the planner skill, reviewed in a loop. */
function unattendedPhase(phase: BoardPhase): BoardPhase {
  const picked: BoardPhase = { key: phase.key, kind: phase.kind };
  for (const field of PHASE_FIELDS) if (phase[field] !== undefined) picked[field] = phase[field];
  if (phase.kind === 'working') picked.autoStart = true;
  if (phase.exitTool?.id === 'submit_plan') picked.exitTool = { ...phase.exitTool, autoApprove: true };
  return workPolicy(picked);
}

/** Stable JSON: key order from the server must not read as a change. */
function canonical(value: unknown): string {
  return JSON.stringify(value, (_key, item: unknown) =>
    item && typeof item === 'object' && !Array.isArray(item)
      ? Object.fromEntries(Object.entries(item).sort(([a], [b]) => a.localeCompare(b)))
      : item,
  );
}

async function ensureUnattendedBoard(projectId: string): Promise<void> {
  const { board } = await api<{
    board: { name: string; description?: string | null; revision: number; phases: BoardPhase[] };
  }>('GET', `/web/factory/projects/${projectId}/boards/work`);
  const phases = board.phases.map(unattendedPhase);
  const current = board.phases.map(phase => {
    const picked: Record<string, unknown> = {};
    for (const field of PHASE_FIELDS) if (phase[field] !== undefined) picked[field] = phase[field];
    return picked;
  });
  if (canonical(phases) === canonical(current)) return;
  await api('PATCH', `/web/factory/projects/${projectId}/boards/work`, {
    name: board.name,
    description: board.description ?? null,
    phases,
    expectedRevision: board.revision,
  });
  log(`board: ${projectId} work policy applied`);
}

async function ensureRepository(projectId: string, base: Connection): Promise<void> {
  const { environment } = await api<{
    environment: { repositories: { projectRepositoryId: string; setupCommand: string | null }[] };
  }>('GET', `/web/factory/projects/${projectId}/environment`);
  if (environment.repositories.length === 0) {
    const { connection } = await api<{ connection: Connection }>(
      'POST',
      `/web/factory/projects/${projectId}/source-control-connections`,
      { integrationId: base.integrationId, installationId: base.installationId },
    );
    await api('POST', `/web/factory/projects/${projectId}/source-control-connections/${connection.id}/repositories`, {
      repositoryId: base.repositories![0]!.repositoryId,
      setupCommand: JJ_SETUP,
    });
    log(`repository: linked to ${projectId}`);
    return;
  }
  const stale = environment.repositories.filter(repo => repo.setupCommand !== JJ_SETUP);
  if (stale.length === 0) return;
  await api('PATCH', `/web/factory/projects/${projectId}/environment`, {
    repositories: stale.map(repo => ({ projectRepositoryId: repo.projectRepositoryId, setupCommand: JJ_SETUP })),
  });
  log(`repository: JJ setup set on ${projectId}`);
}

interface RuleCondition {
  field: string;
  operator: string;
  value?: unknown;
}

interface RuleGroup {
  operator: 'AND' | 'OR';
  conditions: (RuleCondition | RuleGroup)[];
}

interface IntakeRoute {
  id: string;
  name: string;
  enabled: boolean;
  revision: number;
  when: RuleGroup | null;
}

/**
 * Keeps each pull request on one lane: the filing lane takes only pull requests no Factory card
 * opened, and the other lane files none (a Factory card's own pull request joins it unrouted).
 */
async function ensurePullRequestRoutes(projectId: string, lane: Lane): Promise<void> {
  const { intakeRoutes } = await api<{ intakeRoutes: IntakeRoute[] }>(
    'GET',
    `/web/factory/projects/${projectId}/intake-routes`,
  );
  for (const route of intakeRoutes) {
    if (!PULL_REQUEST_ROUTES.includes(route.name)) continue;
    const path = `/web/factory/projects/${projectId}/intake-routes/${route.id}`;
    if (!lane.filesPullRequests) {
      if (!route.enabled) continue;
      await api('PATCH', path, { enabled: false, expectedRevision: route.revision });
      log(`intake: "${route.name}" disabled on lane ${lane.key}`);
      continue;
    }
    const isFromFactory = (condition: RuleCondition | RuleGroup): boolean =>
      'field' in condition && condition.field === NOT_FROM_FACTORY.field;
    const isGate = (condition: RuleCondition | RuleGroup): boolean =>
      isFromFactory(condition) &&
      'operator' in condition &&
      condition.operator === NOT_FROM_FACTORY.operator &&
      (condition as RuleCondition).value === NOT_FROM_FACTORY.value;
    // Only a top-level AND applies the gate to every pull request the route takes.
    const and = route.when?.operator === 'AND' ? route.when.conditions : null;
    const gated = and !== null && and.some(isGate) && and.filter(isFromFactory).length === 1;
    if (route.enabled && gated) continue;
    // Any other `pullRequest.fromFactory` test is replaced; appending to an OR group would widen
    // the route, so anything but AND is wrapped.
    const when: RuleGroup =
      and !== null
        ? { operator: 'AND', conditions: [...and.filter(condition => !isFromFactory(condition)), NOT_FROM_FACTORY] }
        : { operator: 'AND', conditions: route.when ? [route.when, NOT_FROM_FACTORY] : [NOT_FROM_FACTORY] };
    await api('PATCH', path, { enabled: true, ...(gated ? {} : { when }), expectedRevision: route.revision });
    log(`intake: "${route.name}" files only pull requests no Factory card opened, on lane ${lane.key}`);
  }
}

/** Lanes whose model Factory can run now, each with its project ready. */
async function readyLanes(): Promise<{ lane: Lane; projectId: string }[]> {
  const { models } = await api<{ models: { id: string }[] }>('GET', '/web/config/models');
  const { projects } = await api<{ projects: Project[] }>('GET', '/web/factory/projects');
  const { connections } = await api<{ connections: Connection[] }>(
    'GET',
    `/web/factory/projects/${BASE_PROJECT}/source-control-connections`,
  );
  const base = connections.find(connection => connection.repositories?.length);
  if (!base) throw new Error('The base velvet-ballistics project has no linked repository');

  const ready: { lane: Lane; projectId: string }[] = [];
  for (const lane of LANES) {
    const modelId = models
      .map(model => model.id)
      .filter(id => lane.model.test(id))
      .sort()
      .at(-1);
    if (!modelId) continue;
    let project = projects.find(candidate => candidate.name === lane.name);
    if (!project) {
      ({ project } = await api<{ project: Project }>('POST', '/web/factory/projects', {
        name: lane.name,
        defaultModelId: modelId,
        modelScope: 'factory',
      }));
      log(`lane ${lane.key}: created project ${project.id} on ${modelId}`);
    } else if (project.defaultModelId !== modelId) {
      await api('PATCH', `/web/factory/projects/${project.id}`, { defaultModelId: modelId, modelScope: 'factory' });
      log(`lane ${lane.key}: model -> ${modelId}`);
    }
    await ensureRepository(project.id, base);
    await ensureUnattendedBoard(project.id);
    await ensurePullRequestRoutes(project.id, lane);
    ready.push({ lane, projectId: project.id });
  }
  return ready;
}

// ── Cards ────────────────────────────────────────────────────────────────────

interface ListedCard extends CardRef {
  title: string;
  stages: string[];
  stageHistory?: { stage: string; enteredAt: string; exitedAt?: string }[];
  workItem?: { sources?: { sourceType: string; url?: string; metadata?: { merged?: boolean } }[] };
}

/** The bead cards of a project. The list answers the whole board; its `cursor` is a since-token, not a page. */
async function beadCards(projectId: string): Promise<Map<string, Card>> {
  const cards = new Map<string, Card>();
  const { workItems } = await api<{ workItems: ListedCard[] }>('GET', `/web/factory/projects/${projectId}/work-items`);
  for (const item of workItems) {
    const beadId = BEAD_TAG.exec(item.title)?.[1];
    if (!beadId) continue;
    const merged = item.workItem?.sources?.find(
      source => source.sourceType === 'pull-request' && source.metadata?.merged === true,
    );
    const entered = (item.stageHistory ?? [])
      .filter(entry => entry.exitedAt === undefined)
      .map(entry => Date.parse(entry.enteredAt));
    cards.set(beadId, {
      id: item.id,
      revision: item.revision,
      title: item.title,
      stages: item.stages,
      stageEnteredAt: entered.length > 0 ? Math.max(...entered) : 0,
      ...(merged ? { mergedPullRequest: merged.url ?? 'a merged pull request' } : {}),
    });
  }
  return cards;
}

/** The newest decision of each card in `cardIds`. */
async function latestDecisions(projectId: string, cardIds: Set<string>): Promise<Map<string, Decision>> {
  const latest = new Map<string, Decision>();
  let before: string | undefined;
  for (let page = 0; page < DECISION_PAGES && latest.size < cardIds.size; page++) {
    const query = new URLSearchParams({ limit: '50', ...(before ? { before } : {}) });
    const { decisions, nextCursor } = await api<{ decisions: Decision[]; nextCursor?: string }>(
      'GET',
      `/web/factory/projects/${projectId}/decisions?${query}`,
    );
    for (const decision of decisions) {
      const cardId = decision.workItemId;
      if (cardId && cardIds.has(cardId) && !latest.has(cardId)) latest.set(cardId, decision);
    }
    if (!nextCursor) break;
    before = nextCursor;
  }
  return latest;
}

/**
 * Retries a card's failed run once when Factory allows it. Returns whether the card is parked: its
 * run in the current stage failed and Factory will not run it again. A failure Factory marks
 * non-retryable stays parked (a fresh run could duplicate work whose end was lost); it is
 * reported on the bead once for a person.
 */
async function tend(
  projectId: string,
  beadId: string,
  card: Card,
  decision: Decision | undefined,
  state: FeederState,
  onWrite: () => void,
): Promise<boolean> {
  if (decision?.status !== 'failed') return false;
  // A failure from before the card entered its current stage belongs to a phase it has left.
  if (Date.parse(decision.createdAt) < card.stageEnteredAt) return false;
  const failure = `${decision.role ?? 'phase'} run failed (${decision.failureCode ?? 'unknown'})`;
  if (decision.canRetry && !state.retried[decision.id]) {
    state.retried[decision.id] = new Date().toISOString();
    try {
      await api('POST', `/web/factory/projects/${projectId}/decisions/${decision.id}/retry`);
      log(`${beadId}: retried, ${failure}`);
      return false;
    } catch (error) {
      const message = (error as Error).message.split('\n')[0];
      // Only Factory refusing the retry parks the card; a transport or server fault is tried again next pass.
      if (!isRefusal(error)) {
        delete state.retried[decision.id];
        log(`${beadId}: retry not sent, ${failure}: ${message}; trying again next pass`);
        return true;
      }
      log(`${beadId}: retry refused, ${failure}: ${message}`);
    }
  }
  if (!state.reported[decision.id]) {
    onWrite();
    await bd(
      'comments',
      'add',
      beadId,
      `Factory card "${card.title}" is parked: its ${failure} and Factory will not run it again` +
        ` (${(decision.lastError ?? '').slice(0, 300)}). A person must restart or cancel the card.`,
    );
    state.reported[decision.id] = new Date().toISOString();
    log(`${beadId}: parked, ${failure}`);
  }
  return true;
}

function cardDescription(bead: Bead): string {
  const notes = [
    '---',
    'Notes from the repository owner for this Factory card:',
    `- This card implements bead ${bead.id}. The coordinator already claimed it in the beads database. Do not run \`bd\` in this clone: its tracker config points at a stale remote. Put follow-up work in the pull request description.`,
    "- This Factory session's directory under ~/src/isoloated/scarlett/ is the isolated workspace the owner assigned for this bead. Session setup initialized a colocated JJ repository. Before editing, check that `git rev-parse --show-toplevel` and `jj root` both resolve to this checkout, and stop if they do not.",
    "- The owner asks you to commit on this session's branch, push it, and open a pull request against main. Do not merge it.",
    '- No assistant, model, or tool attribution in commits, pull request text, code, or comments.',
  ].join('\n');
  const header = `Bead ${bead.id} · P${bead.priority} · ${bead.issue_type}\n\n`;
  const room = DESCRIPTION_MAX - header.length - notes.length - 64;
  let body = (bead.description ?? '').trim() || '(no description in the bead)';
  if (body.length > room) body = `${body.slice(0, room)}\n\n[bead description truncated]`;
  return `${header}${body}\n\n${notes}`;
}

async function createCard(projectId: string, bead: Bead): Promise<CardRef> {
  const { workItem } = await api<{ workItem: CardRef }>('POST', `/web/factory/projects/${projectId}/work-items`, {
    title: `[${bead.id}] ${bead.title}`.slice(0, 500),
    description: cardDescription(bead),
    board: 'work',
    // Factory files a builder's pull request on the card that authored it only when that card has
    // a source of its own (a source-less card would become a pull-request card); without one every
    // build's pull request lands on a separate card and the bead card parks in Building.
    externalSource: { integrationId: 'beads', type: 'issue', externalId: `beads:${bead.id}` },
  });
  return workItem;
}

async function moveToPlanning(projectId: string, card: CardRef, beadId: string): Promise<void> {
  await api('POST', `/web/factory/projects/${projectId}/work-items/${card.id}/transition`, {
    board: 'work',
    stage: 'planning',
    expectedRevision: card.revision,
    requestId: randomUUID(),
    cause: `velvet feeder dispatched ${beadId}`,
  });
}

// ── Pass ─────────────────────────────────────────────────────────────────────

async function readyBeads(): Promise<Bead[]> {
  const beads = JSON.parse(await bd('ready', '-n', '1000', '--json')) as Bead[];
  return beads
    .filter(bead => bead.issue_type !== 'epic' && bead.status === 'open')
    // Beads held by other agents stay theirs; only unassigned and owner-held beads are fed.
    .filter(bead => !bead.assignee || bead.assignee === OWNER)
    .sort((a, b) => a.priority - b.priority || a.created_at.localeCompare(b.created_at));
}

/** Reopens a bead; clears the assignee only when the feeder set it. */
async function releaseClaim(beadId: string): Promise<void> {
  const [bead] = JSON.parse(await bd('show', beadId, '--json')) as Bead[];
  await bd('update', beadId, '--status', 'open', ...(bead?.assignee === ACTOR ? ['--assignee', ''] : []));
}

/** Settles a finished card's bead; `onWrite` fires before each bead write. */
async function settle(beadId: string, card: Card, state: FeederState, onWrite: () => void): Promise<void> {
  if (state.settled[card.id]) return;
  if (card.mergedPullRequest) {
    onWrite();
    await bd('close', beadId, '--reason', `Merged in ${card.mergedPullRequest}`);
    state.settled[card.id] = 'closed';
    log(`${beadId}: closed (${card.mergedPullRequest})`);
  } else if (card.stages.includes('canceled')) {
    onWrite();
    await releaseClaim(beadId);
    await bd('comments', 'add', beadId, `Factory card "${card.title}" was canceled; claim released.`);
    state.settled[card.id] = 'released';
    log(`${beadId}: released (card canceled)`);
  } else if (card.stages.includes('done')) {
    onWrite();
    await bd(
      'comments',
      'add',
      beadId,
      `Factory card "${card.title}" finished without a merged pull request; needs a person to decide whether the bead is done.`,
    );
    state.settled[card.id] = 'flagged';
    log(`${beadId}: flagged (done without merge)`);
  }
}

async function pass(state: FeederState): Promise<void> {
  let wrote = false;
  try {
    await dispatchPass(state, () => {
      wrote = true;
    });
  } finally {
    // Every bead write reaches DoltHub, including writes made before a failure;
    // a failed push is retried next pass.
    if (wrote || state.pushPending) {
      try {
        await bd('dolt', 'push');
        state.pushPending = false;
      } catch (error) {
        state.pushPending = true;
        log(`dolt push failed, retrying next pass: ${(error as Error).message.split('\n')[0]}`);
      }
    }
    await saveState(state);
  }
}

/** Settles finished cards, tends stalled ones, and tops up every lane; `onWrite` fires before each bead write. */
async function dispatchPass(state: FeederState, onWrite: () => void): Promise<void> {
  const lanes = await readyLanes();
  const cardsByLane = new Map<string, Map<string, Card>>();
  const parkedByLane = new Map<string, Set<string>>();
  const carded = new Set<string>();
  for (const { lane, projectId } of lanes) {
    const cards = await beadCards(projectId);
    cardsByLane.set(lane.key, cards);
    for (const [beadId, card] of cards) {
      carded.add(beadId);
      await settle(beadId, card, state, onWrite);
    }
    const active = [...cards].filter(
      ([, card]) => !state.settled[card.id] && card.stages.some(stage => ACTIVE_STAGES.includes(stage)),
    );
    const decisions = await latestDecisions(projectId, new Set(active.map(([, card]) => card.id)));
    const parked = new Set<string>();
    for (const [beadId, card] of active) {
      if (await tend(projectId, beadId, card, decisions.get(card.id), state, onWrite)) parked.add(card.id);
    }
    parkedByLane.set(lane.key, parked);
  }

  const queue = (await readyBeads()).filter(bead => !carded.has(bead.id));
  for (const { lane, projectId } of lanes) {
    const cards = [...cardsByLane.get(lane.key)!.entries()];
    const parked = parkedByLane.get(lane.key)!;
    const live = cards.filter(
      ([, card]) => !parked.has(card.id) && card.stages.some(stage => ACTIVE_STAGES.includes(stage)),
    );
    const onGpu = live.filter(([, card]) => card.stages.some(stage => GPU_STAGES.includes(stage))).length;
    let free = Math.min(LANE_GPU_SLOTS - onGpu, LANE_MAX_CARDS - live.length);
    if (parked.size >= LANE_PARKED_MAX) {
      log(`lane ${lane.key}: ${parked.size} cards parked, taking no new beads`);
      free = 0;
    }
    // A card left in Intake by a failed move goes first: its bead is already claimed.
    for (const [beadId, card] of cards) {
      if (free <= 0) break;
      if (!card.stages.includes('intake') || state.settled[card.id]) continue;
      await moveToPlanning(projectId, card, beadId);
      log(`${beadId}: moved to Planning in lane ${lane.key}`);
      free -= 1;
    }
    while (free > 0) {
      const bead = queue.shift();
      if (!bead) break;
      try {
        onWrite();
        // The feeder is always the audit actor. A bead the owner holds keeps its
        // assignee and is only marked in progress; an unassigned one is claimed.
        await bd('update', bead.id, ...(bead.assignee ? ['--status', 'in_progress'] : ['--claim']));
      } catch (error) {
        log(`${bead.id}: claim refused, skipping (${(error as Error).message.split('\n')[0]})`);
        continue;
      }
      let card: CardRef;
      try {
        card = await createCard(projectId, bead);
      } catch (error) {
        await releaseClaim(bead.id);
        throw error;
      }
      // A failed move leaves the card in Intake; the next pass retries it.
      await moveToPlanning(projectId, card, bead.id);
      log(`${bead.id}: dispatched to lane ${lane.key}`);
      free -= 1;
    }
  }
}

async function main(): Promise<void> {
  const [command, flag] = process.argv.slice(2);
  if (command !== 'feed') {
    console.error('usage: node scripts/velvet-factory.ts feed [--once]');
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
