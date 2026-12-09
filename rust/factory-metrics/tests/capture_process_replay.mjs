import { registerHooks } from "node:module";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST;
if (!factoryDist) throw new Error("FACTORY_DIST is required");

const samples = [
  {
    at_ms: 1_500,
    cpu_delta: { user_us: 250_000, system_us: 50_000 },
    cpu: { user_us: 1_250_000, system_us: 550_000 },
    uptime_seconds: 10,
    memory: { rss_bytes: 1_000_000, heap_used_bytes: 400_000, heap_limit_bytes: 800_000 },
    event_loop: { count: 3, mean_ns: 35_000_000, p95_ns: 27_000_000, max_ns: 66_000_000, utilization: 0.25 },
  },
  {
    at_ms: 2_500,
    cpu_delta: { user_us: 125_000, system_us: 25_000 },
    cpu: { user_us: 1_375_000, system_us: 575_000 },
    uptime_seconds: 10.5,
    memory: { rss_bytes: 1_048_576, heap_used_bytes: 600_000, heap_limit_bytes: 1_200_000 },
    event_loop: { count: 0, mean_ns: 10_000_000, p95_ns: 20_000_000, max_ns: 0, utilization: 0.5 },
  },
  {
    at_ms: 2_500,
    cpu_delta: { user_us: 25_000, system_us: 5_000 },
    cpu: { user_us: 1_400_000, system_us: 580_000 },
    uptime_seconds: 11,
    memory: { rss_bytes: 1_100_000, heap_used_bytes: 900_000, heap_limit_bytes: 1_000_000 },
    event_loop: { count: 1, mean_ns: 20_000_000, p95_ns: 20_000_000, max_ns: 20_000_000, utilization: 0.75 },
  },
  {
    at_ms: 3_500,
    cpu_delta: { user_us: 100_000, system_us: 20_000 },
    cpu: { user_us: 1_500_000, system_us: 600_000 },
    uptime_seconds: 12,
    memory: { rss_bytes: 1_200_000, heap_used_bytes: 500_000, heap_limit_bytes: 1_000_000 },
    event_loop: { count: 2, mean_ns: 22_000_000, p95_ns: 25_000_000, max_ns: 30_000_000, utilization: 1 },
  },
  {
    at_ms: 4_500,
    cpu_delta: { user_us: 160_000, system_us: 30_000 },
    cpu: { user_us: 1_680_000, system_us: 635_000 },
    uptime_seconds: 12.5,
    memory: { rss_bytes: 1_250_000, heap_used_bytes: 600_000, heap_limit_bytes: 1_000_000 },
    event_loop: { count: 3, mean_ns: 25_000_000, p95_ns: 30_000_000, max_ns: 40_000_000, utilization: 0.25 },
  },
  {
    at_ms: 5_500,
    cpu_delta: { user_us: 20_000, system_us: 10_000 },
    cpu: { user_us: 1_715_000, system_us: 650_000 },
    uptime_seconds: 13.5,
    memory: { rss_bytes: 1_300_000, heap_used_bytes: 700_000, heap_limit_bytes: 1_000_000 },
    event_loop: { count: 4, mean_ns: 25_000_000, p95_ns: 22_000_000, max_ns: 55_000_000, utilization: 0.5 },
  },
];
const initial = {
  at_ms: 1_000,
  cpu: { user_us: 1_000_000, system_us: 500_000 },
};
const cpuBaselines = [initial.cpu, ...samples.map((sample) => sample.cpu)];
const cpuDeltas = samples.map((sample) => ({
  user: sample.cpu_delta.user_us,
  system: sample.cpu_delta.system_us,
}));
const eventLoopSamples = samples.map((sample) => sample.event_loop);
const heapLimits = samples.map((sample) => sample.memory.heap_limit_bytes);
const memories = samples.map((sample) => ({
  rss: sample.memory.rss_bytes,
  heapUsed: sample.memory.heap_used_bytes,
}));
const uptimes = samples.map((sample) => sample.uptime_seconds);
const times = [initial.at_ms, ...samples.map((sample) => sample.at_ms)];
let failFirstSchedulerRead = true;
let loopIndex = 0;
let heapLimitIndex = 0;
let cpuBaselineIndex = 0;
let cpuDeltaIndex = 0;
let memoryIndex = 0;
let uptimeIndex = 0;
let timeIndex = 0;
let baselineUtilizationIndex = 0;
let utilizationIndex = 0;

globalThis.__processReplay = {
  eventLoopSamples,
  heapLimits,
  get failFirstSchedulerRead() {
    return failFirstSchedulerRead;
  },
  set failFirstSchedulerRead(value) {
    failFirstSchedulerRead = value;
  },
  get loopIndex() {
    return loopIndex;
  },
  set loopIndex(value) {
    loopIndex = value;
  },
  get heapLimitIndex() {
    return heapLimitIndex;
  },
  set heapLimitIndex(value) {
    heapLimitIndex = value;
  },
};

const mocks = new Map([
  ["fs", `export function readFileSync(path, encoding) {
    if (path === "/sys/fs/cgroup/cpu.max" && encoding === "utf8") return "200000 100000";
    throw new Error("unexpected filesystem path: " + path);
  }`],
  ["os", `export function availableParallelism() { return 8; }`],
  ["perf_hooks", `
    export class PerformanceObserver {}
    export const constants = { NODE_PERFORMANCE_GC_MAJOR: 1, NODE_PERFORMANCE_GC_INCREMENTAL: 2 };
    export function monitorEventLoopDelay() {
      return {
        get count() {
          if (globalThis.__processReplay.failFirstSchedulerRead) {
            globalThis.__processReplay.failFirstSchedulerRead = false;
            throw new Error("scheduler unavailable");
          }
          return globalThis.__processReplay.eventLoopSamples[Math.min(globalThis.__processReplay.loopIndex, globalThis.__processReplay.eventLoopSamples.length - 1)].count;
        },
        get mean() { return globalThis.__processReplay.eventLoopSamples[Math.min(globalThis.__processReplay.loopIndex, globalThis.__processReplay.eventLoopSamples.length - 1)].mean_ns; },
        percentile() { return globalThis.__processReplay.eventLoopSamples[Math.min(globalThis.__processReplay.loopIndex, globalThis.__processReplay.eventLoopSamples.length - 1)].p95_ns; },
        get max() { return globalThis.__processReplay.eventLoopSamples[Math.min(globalThis.__processReplay.loopIndex, globalThis.__processReplay.eventLoopSamples.length - 1)].max_ns; },
        reset() { globalThis.__processReplay.loopIndex += 1; },
        enable() {},
        disable() {},
      };
    }
  `],
  ["v8", `export function getHeapStatistics() { return { heap_size_limit: globalThis.__processReplay.heapLimits[globalThis.__processReplay.heapLimitIndex++] }; }`],
]);

registerHooks({
  resolve(specifier, context, nextResolve) {
    const source = mocks.get(specifier);
    return source === undefined
      ? nextResolve(specifier, context)
      : { url: `data:text/javascript,${encodeURIComponent(source)}`, shortCircuit: true };
  },
});

Object.defineProperty(globalThis, "performance", {
  configurable: true,
  value: {
    now() {
      return times[timeIndex++];
    },
    eventLoopUtilization(previous) {
      if (previous !== undefined) {
        return { utilization: samples[utilizationIndex++].event_loop.utilization };
      }
      return { baseline: baselineUtilizationIndex++ };
    },
  },
});
process.cpuUsage = (previous) => {
  if (previous !== undefined) {
    const expected = cpuBaselines[cpuBaselineIndex - 1];
    if (previous.user !== expected.user_us || previous.system !== expected.system_us) {
      throw new Error("original collector did not retain the expected CPU baseline");
    }
    return cpuDeltas[cpuDeltaIndex++];
  }
  const baseline = cpuBaselines[cpuBaselineIndex++];
  return { user: baseline.user_us, system: baseline.system_us };
};
process.memoryUsage = () => memories[memoryIndex++];
process.uptime = () => uptimes[uptimeIndex++];

const originalPath = resolve(factoryDist, "metrics/collectors/process.js");
const { processCollector } = await import(pathToFileURL(originalPath).href);
const collector = processCollector();
const collect = () => {
  const records = [];
  try {
    collector.collect({
      emit(name, value, labels = {}) {
        if (Number.isFinite(value)) records.push({ name, value, labels: { ...labels, service: "worker" } });
      },
    });
    return { error: null, records };
  } catch (error) {
    return { error: error.message, records };
  }
};
const attempts = [collect(), collect(), collect(), collect(), collect(), collect(), collect()];
collector.stop();
if (attempts[0].error !== "scheduler unavailable" || attempts.slice(1).some(({ error }) => error !== null)) {
  throw new Error(`the process collector did not follow the deterministic replay outcomes: ${JSON.stringify(attempts.map(({ error }) => error))}`);
}
const recordsForFixture = (records) => records.map(({ name, value, labels }) => {
  const extra = Object.entries(labels).filter(([key]) => key !== "service");
  if (extra.length === 0) return [name, value];
  if (extra.length === 1) return [name, value, extra[0][0], extra[0][1]];
  throw new Error("process metric emitted unexpected labels");
});
const steps = attempts.map((attempt, index) => ({
  ...(index === 0 ? { error: attempt.error } : { sample: samples[index - 1] }),
  expected: recordsForFixture(attempt.records),
}));
const fixture = {
  cpu_limit: { parallelism_cores: 8, quota: 200_000, period: 100_000 },
  initial,
  steps,
};
const inlineJson = (value) => {
  if (Array.isArray(value)) return `[${value.map(inlineJson).join(", ")}]`;
  if (value !== null && typeof value === "object") {
    return `{ ${Object.entries(value).map(([key, entry]) => `${JSON.stringify(key)}: ${inlineJson(entry)}`).join(", ")} }`;
  }
  return JSON.stringify(value);
};
const stringifyFixture = (value, depth = 0, key = "") => {
  const spaces = " ".repeat(depth);
  if (Array.isArray(value)) {
    if (value.length === 0) return "[]";
    return `[\n${value.map((entry) => `${" ".repeat(depth + 2)}${key === "expected" ? inlineJson(entry) : stringifyFixture(entry, depth + 2)}`).join(",\n")}\n${spaces}]`;
  }
  if (value !== null && typeof value === "object") {
    if (["cpu", "cpu_delta", "memory", "event_loop"].includes(key)) return inlineJson(value);
    const entries = Object.entries(value).map(([entryKey, entry]) =>
      `${" ".repeat(depth + 2)}${JSON.stringify(entryKey)}: ${stringifyFixture(entry, depth + 2, entryKey)}`);
    return `{\n${entries.join(",\n")}\n${spaces}}`;
  }
  return JSON.stringify(value);
};
process.stdout.write(`${stringifyFixture(fixture)}\n`);
