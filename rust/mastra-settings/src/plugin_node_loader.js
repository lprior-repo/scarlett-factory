// Runs the vendored Node 24.14.0 built-in sources (`node-lib/`, byte-identical upstream files) inside
// the plugin runtime. Node's own wrapper parameters are supplied here: `primordials` from
// `internal/per_context/primordials`, `internalBinding` from the table below. Plugin code cannot
// import this module; `plugin_modules` only hands its exports to the `node:*` facades.
import * as host from "scarlett-internal:node-host";

// Captured before any plugin code runs, so later edits to built-in prototypes cannot change what
// the brand probes below report.
const ObjectToString = Object.prototype.toString;
const ObjectGetPrototypeOf = Object.getPrototypeOf;
const ObjectGetOwnPropertyDescriptor = Object.getOwnPropertyDescriptor;
const ObjectPrototypeHasOwn = Object.prototype.hasOwnProperty;
const ReflectApply = Reflect.apply;
const ArrayIsArray = Array.isArray;
const StringFn = String;
const SymbolToStringTag = Symbol.toStringTag;
const functionToString = Function.prototype.toString;
const dateGetTimeFn = Date.prototype.getTime;
const dateGetTime = (value) => ReflectApply(dateGetTimeFn, value, []);
const mapHas = Map.prototype.has;
const setHas = Set.prototype.has;
const weakMapHas = WeakMap.prototype.has;
const weakSetHas = WeakSet.prototype.has;
const mapForEach = Map.prototype.forEach;
const setForEach = Set.prototype.forEach;
const numberValueOf = Number.prototype.valueOf;
const stringValueOf = String.prototype.valueOf;
const booleanValueOf = Boolean.prototype.valueOf;
const symbolValueOf = Symbol.prototype.valueOf;
const bigintValueOf = BigInt.prototype.valueOf;
const regexpSourceGetter = ObjectGetOwnPropertyDescriptor(RegExp.prototype, "source").get;
const regexpSourceGet = (value) => ReflectApply(regexpSourceGetter, value, []);
const arrayBufferByteLengthGet = ObjectGetOwnPropertyDescriptor(ArrayBuffer.prototype, "byteLength").get;
const sharedArrayBufferByteLengthGet = ObjectGetOwnPropertyDescriptor(
  globalThis.SharedArrayBuffer.prototype,
  "byteLength",
).get;
const dataViewByteLengthGet = ObjectGetOwnPropertyDescriptor(DataView.prototype, "byteLength").get;
const arrayBufferByteLength = (value) => ReflectApply(arrayBufferByteLengthGet, value, []);
const sharedArrayBufferByteLength = (value) => ReflectApply(sharedArrayBufferByteLengthGet, value, []);
const dataViewByteLength = (value) => ReflectApply(dataViewByteLengthGet, value, []);
const objectToStringOf = (value) => ReflectApply(ObjectToString, value, []);
const functionToStringOf = (value) => ReflectApply(functionToString, value, []);
const asyncFunctionPrototype = ObjectGetPrototypeOf(async function () {});
const generatorFunctionPrototype = ObjectGetPrototypeOf(function* () {});
const generatorPrototype = generatorFunctionPrototype.prototype;
const mapIteratorPrototype = ObjectGetPrototypeOf(new Map().entries());
const setIteratorPrototype = ObjectGetPrototypeOf(new Set().values());
const booleanPrototype = Boolean.prototype;

const PROPERTY_ONLY_ENUMERABLE = 2;
const PROMISE_PENDING = 0;
const PROMISE_FULFILLED = 1;
const PROMISE_REJECTED = 2;

const privateSymbols = {
  arrow_message_private_symbol: Symbol("node:arrowMessage"),
  decorated_private_symbol: Symbol("node:decorated"),
};
const perIsolateSymbols = {};

function succeeds(fn, value) {
  try {
    ReflectApply(fn, undefined, [value]);
    return true;
  } catch {
    return false;
  }
}

function isBoxed(value, valueOf) {
  if (typeof value !== "object" || value === null) return false;
  try {
    ReflectApply(valueOf, value, []);
    return true;
  } catch {
    return false;
  }
}

const types = {
  isExternal: () => false,
  isDate: (value) => typeof value === "object" && value !== null && succeeds(dateGetTime, value),
  isArgumentsObject: (value) =>
    typeof value === "object" &&
    value !== null &&
    objectToStringOf(value) === "[object Arguments]" &&
    !ReflectApply(ObjectPrototypeHasOwn, value, [SymbolToStringTag]),
  isBigIntObject: (value) => isBoxed(value, bigintValueOf),
  isBooleanObject: (value) => isBoxed(value, booleanValueOf),
  isNumberObject: (value) => isBoxed(value, numberValueOf),
  isStringObject: (value) => isBoxed(value, stringValueOf),
  isSymbolObject: (value) => isBoxed(value, symbolValueOf),
  isBoxedPrimitive: (value) =>
    types.isBigIntObject(value) ||
    types.isBooleanObject(value) ||
    types.isNumberObject(value) ||
    types.isStringObject(value) ||
    types.isSymbolObject(value),
  isNativeError: (value) => host.isNativeError(value),
  isRegExp: (value) => typeof value === "object" && value !== null && succeeds(regexpSourceGet, value),
  isAsyncFunction: (value) =>
    typeof value === "function" && ObjectGetPrototypeOf(value) === asyncFunctionPrototype,
  isGeneratorFunction: (value) =>
    typeof value === "function" && ObjectGetPrototypeOf(value) === generatorFunctionPrototype,
  isGeneratorObject: (value) => {
    if (typeof value !== "object" || value === null) return false;
    const proto = ObjectGetPrototypeOf(value);
    return proto !== null && ObjectGetPrototypeOf(proto) === generatorPrototype;
  },
  isPromise: (value) => host.isPromise(value),
  isProxy: (value) => host.isProxy(value),
  isMap: (value) => typeof value === "object" && value !== null && succeeds(mapHasProbe, value),
  isSet: (value) => typeof value === "object" && value !== null && succeeds(setHasProbe, value),
  isWeakMap: (value) => typeof value === "object" && value !== null && succeeds(weakMapHasProbe, value),
  isWeakSet: (value) => typeof value === "object" && value !== null && succeeds(weakSetHasProbe, value),
  isMapIterator: (value) =>
    typeof value === "object" && value !== null && ObjectGetPrototypeOf(value) === mapIteratorPrototype,
  isSetIterator: (value) =>
    typeof value === "object" && value !== null && ObjectGetPrototypeOf(value) === setIteratorPrototype,
  isArrayBuffer: (value) =>
    typeof value === "object" && value !== null && succeeds(arrayBufferByteLength, value),
  isSharedArrayBuffer: (value) =>
    typeof value === "object" && value !== null && succeeds(sharedArrayBufferByteLength, value),
  isAnyArrayBuffer: (value) => types.isArrayBuffer(value) || types.isSharedArrayBuffer(value),
  isDataView: (value) => typeof value === "object" && value !== null && succeeds(dataViewByteLength, value),
  isModuleNamespaceObject: (value) =>
    typeof value === "object" &&
    value !== null &&
    ObjectGetPrototypeOf(value) === null &&
    objectToStringOf(value) === "[object Module]",
};

// Probes for the four keyed collections: `has` only throws when `this` is not that collection.
function mapHasProbe(value) {
  ReflectApply(mapHas, value, [undefined]);
}
function setHasProbe(value) {
  ReflectApply(setHas, value, [undefined]);
}
function weakMapHasProbe(value) {
  ReflectApply(weakMapHas, value, [undefined]);
}
function weakSetHasProbe(value) {
  ReflectApply(weakSetHas, value, [undefined]);
}

function ownKeysFiltered(object, filter) {
  const keys = Reflect.ownKeys(object).filter((key) => typeof key !== "string" || !isArrayIndex(key));
  if ((filter & PROPERTY_ONLY_ENUMERABLE) === 0) return keys;
  return keys.filter((key) => ObjectGetOwnPropertyDescriptor(object, key)?.enumerable);
}

function isArrayIndex(key) {
  const index = Number(key);
  return String(index >>> 0) === key && index >>> 0 !== 4294967295;
}

function previewEntries(value, isKeyValue) {
  let flat = [];
  let pairs = false;
  if (typeof value === "object" && value !== null) {
    if (succeeds(mapHasProbe, value) === true) {
      ReflectApply(mapForEach, value, [(v, k) => flat.push(k, v)]);
      pairs = true;
    } else if (succeeds(setHasProbe, value) === true) {
      ReflectApply(setForEach, value, [(v) => flat.push(v)]);
    }
  }
  return isKeyValue ? [flat, pairs] : flat;
}

function getConstructorName(object) {
  for (let current = object; current !== null; current = ObjectGetPrototypeOf(current)) {
    const descriptor = ObjectGetOwnPropertyDescriptor(current, "constructor");
    if (descriptor && typeof descriptor.value === "function" && descriptor.value.name !== "") {
      return descriptor.value.name;
    }
  }
  return "";
}

function getPromiseDetails(promise) {
  const details = host.promiseDetails(promise);
  if (details === undefined) return undefined;
  return details[0] === PROMISE_PENDING ? [PROMISE_PENDING] : details;
}

const signals = {
  SIGHUP: 1, SIGINT: 2, SIGQUIT: 3, SIGILL: 4, SIGTRAP: 5, SIGABRT: 6, SIGIOT: 6, SIGBUS: 7,
  SIGFPE: 8, SIGKILL: 9, SIGUSR1: 10, SIGSEGV: 11, SIGUSR2: 12, SIGPIPE: 13, SIGALRM: 14,
  SIGTERM: 15, SIGCHLD: 17, SIGSTKFLT: 16, SIGCONT: 18, SIGSTOP: 19, SIGTSTP: 20, SIGTTIN: 21,
  SIGTTOU: 22, SIGURG: 23, SIGXCPU: 24, SIGXFSZ: 25, SIGVTALRM: 26, SIGPROF: 27, SIGWINCH: 28,
  SIGIO: 29, SIGPOLL: 29, SIGPWR: 30, SIGSYS: 31,
};

const cliOptions = {
  "--pending-deprecation": false,
  "--no-deprecation": false,
};

// async_wrap state. Node's C++ owns these arrays and JS reads them through the binding object, so
// each array is created once and shared by reference; `async_ids_stack` is replaced only when it grows.
const asyncProviderNames = [
  "NONE", "DIRHANDLE", "DNSCHANNEL", "ELDHISTOGRAM", "FILEHANDLE", "FILEHANDLECLOSEREQ", "BLOBREADER",
  "FSEVENTWRAP", "FSREQCALLBACK", "FSREQPROMISE", "GETADDRINFOREQWRAP", "GETNAMEINFOREQWRAP",
  "HEAPSNAPSHOT", "HTTP2SESSION", "HTTP2STREAM", "HTTP2PING", "HTTP2SETTINGS", "HTTPINCOMINGMESSAGE",
  "HTTPCLIENTREQUEST", "LOCKS", "JSSTREAM", "JSUDPWRAP", "MESSAGEPORT", "PIPECONNECTWRAP",
  "PIPESERVERWRAP", "PIPEWRAP", "PROCESSWRAP", "PROMISE", "QUERYWRAP", "QUIC_ENDPOINT", "QUIC_LOGSTREAM",
  "QUIC_PACKET", "QUIC_SESSION", "QUIC_STREAM", "QUIC_UDP", "SHUTDOWNWRAP", "SIGNALWRAP", "STATWATCHER",
  "STREAMPIPE", "TCPCONNECTWRAP", "TCPSERVERWRAP", "TCPWRAP", "TTYWRAP", "UDPSENDWRAP", "UDPWRAP",
  "SIGINTWATCHDOG", "WORKER", "WORKERCPUPROFILE", "WORKERCPUUSAGE", "WORKERHEAPPROFILE",
  "WORKERHEAPSNAPSHOT", "WORKERHEAPSTATISTICS", "WRITEWRAP", "ZLIB", "CHECKPRIMEREQUEST",
  "PBKDF2REQUEST", "KEYPAIRGENREQUEST", "KEYGENREQUEST", "KEYEXPORTREQUEST", "ARGON2REQUEST",
  "CIPHERREQUEST", "DERIVEBITSREQUEST", "HASHREQUEST", "RANDOMBYTESREQUEST", "RANDOMPRIMEREQUEST",
  "SCRYPTREQUEST", "SIGNREQUEST", "TLSWRAP", "VERIFYREQUEST",
];
const asyncHookFields = new Uint32Array([0, 0, 0, 0, 0, 0, 1, 1, 0]);
const asyncIdFields = new Float64Array([1, 0, 1, -1]);
const asyncExecutionResources = [];
const asyncTopLevelResource = {};
const asyncPromiseHooks = [undefined, undefined, undefined, undefined];
let asyncCallbackTrampoline;
const asyncDestroyQueue = [];
let asyncNativeHooks;
let asyncDestroyScheduled = false;
let asyncContinuationData;
const kCheck = 6;
const kStackLength = 7;
const kExecutionAsyncId = 0;
const kTriggerAsyncId = 1;

function drainAsyncDestroyQueue() {
  asyncDestroyScheduled = false;
  for (const asyncId of asyncDestroyQueue.splice(0)) asyncNativeHooks.destroy(asyncId);
}

function queueAsyncDestroy(asyncId) {
  asyncDestroyQueue.push(asyncId);
  if (!asyncDestroyScheduled) {
    asyncDestroyScheduled = true;
    Promise.resolve().then(drainAsyncDestroyQueue);
  }
}

// Node runs destroy hooks when the resource is collected; QuickJS reports that through a
// finalization callback, which is the only collection signal available here.
const asyncDestroyRegistry = new FinalizationRegistry(({ asyncId, destroyed }) => {
  if (destroyed?.destroyed !== true) queueAsyncDestroy(asyncId);
});

const asyncWrap = {
  async_hook_fields: asyncHookFields,
  async_id_fields: asyncIdFields,
  async_ids_stack: new Float64Array(32),
  execution_async_resources: asyncExecutionResources,
  constants: {
    kInit: 0, kBefore: 1, kAfter: 2, kDestroy: 3, kPromiseResolve: 4, kTotals: 5, kCheck,
    kExecutionAsyncId, kTriggerAsyncId, kAsyncIdCounter: 2, kDefaultTriggerAsyncId: 3,
    kUsesExecutionAsyncResource: 8, kStackLength,
  },
  Providers: Object.fromEntries(asyncProviderNames.map((name, index) => [name, index])),
  setupHooks(hooks) {
    asyncNativeHooks = hooks;
  },
  // Native-initiated callbacks run through this trampoline. The host has none yet (its only call into JS is the
  // top-level plugin load), so the function is recorded and not invoked.
  setCallbackTrampoline(trampoline) {
    asyncCallbackTrampoline = trampoline;
  },
  pushAsyncContext(asyncId, triggerAsyncId) {
    const offset = asyncHookFields[kStackLength];
    if (offset * 2 >= asyncWrap.async_ids_stack.length) {
      const grown = new Float64Array(asyncWrap.async_ids_stack.length * 2);
      grown.set(asyncWrap.async_ids_stack);
      asyncWrap.async_ids_stack = grown;
    }
    asyncWrap.async_ids_stack[offset * 2] = asyncIdFields[kExecutionAsyncId];
    asyncWrap.async_ids_stack[offset * 2 + 1] = asyncIdFields[kTriggerAsyncId];
    asyncHookFields[kStackLength] = offset + 1;
    asyncIdFields[kExecutionAsyncId] = asyncId;
    asyncIdFields[kTriggerAsyncId] = triggerAsyncId;
  },
  popAsyncContext(asyncId) {
    const stackLength = asyncHookFields[kStackLength];
    if (stackLength === 0) return false;
    if (asyncHookFields[kCheck] > 0 && asyncIdFields[kExecutionAsyncId] !== asyncId) {
      throw new Error(
        `async hook stack has become corrupted (actual: ${asyncIdFields[kExecutionAsyncId]}, expected: ${asyncId})`,
      );
    }
    const offset = stackLength - 1;
    asyncIdFields[kExecutionAsyncId] = asyncWrap.async_ids_stack[2 * offset];
    asyncIdFields[kTriggerAsyncId] = asyncWrap.async_ids_stack[2 * offset + 1];
    asyncExecutionResources.length = offset;
    asyncHookFields[kStackLength] = offset;
    return offset > 0;
  },
  executionAsyncResource(index) {
    return index === 0 ? asyncTopLevelResource : undefined;
  },
  clearAsyncIdStack() {
    asyncIdFields[kExecutionAsyncId] = 0;
    asyncIdFields[kTriggerAsyncId] = 0;
    asyncHookFields[kStackLength] = 0;
    asyncExecutionResources.length = 0;
  },
  queueDestroyAsyncId: queueAsyncDestroy,
  // The engine's promise events reach the hooks through the host; `asyncPromiseHooks` backs getPromiseHooks.
  setPromiseHooks(init, before, after, settled) {
    asyncPromiseHooks.splice(0, 4, init, before, after, settled);
    host.setPromiseHooks(init, before, after, settled);
  },
  getPromiseHooks() {
    return [...asyncPromiseHooks];
  },
  registerDestroyHook(resource, asyncId, destroyed) {
    asyncDestroyRegistry.register(resource, { asyncId, destroyed });
  },
};

const errorsBinding = {
  exitCodes: {
    kNoFailure: 0, kGenericUserError: 1, kInternalJSParseError: 3, kInternalJSEvaluationFailure: 4,
    kV8FatalError: 5, kInvalidFatalExceptionMonkeyPatching: 6, kExceptionInFatalExceptionHandler: 7,
    kInvalidCommandLineArgument: 9, kBootstrapFailure: 10, kInvalidCommandLineArgument2: 12,
    kUnsettledTopLevelAwait: 13, kStartupSnapshotFailure: 14, kAbort: 134,
  },
  // Mirrors V8's NoSideEffectsToString for objects. Walks only data descriptors and the prototype chain: no
  // getter, no Proxy trap, and no user code runs, since this runs while a rejection is being reported.
  noSideEffectsToString(value) {
    if (typeof value === "string") return value;
    if (typeof value === "function") return functionToStringOf(value);
    if (value === null || typeof value !== "object") return StringFn(value);
    if (host.isProxy(value)) return "#<Object>";
    if (ArrayIsArray(value)) return "[object Array]";
    if (succeeds(dateGetTime, value)) return "[object Date]";
    if (isBoxed(value, stringValueOf)) return "[object String]";
    if (isBoxed(value, numberValueOf)) return "[object Number]";
    if (isBoxed(value, booleanValueOf)) return "[object Boolean]";
    for (let o = value; o !== null; o = ObjectGetPrototypeOf(o)) {
      if (host.isProxy(o)) return "#<Object>";
      const desc = ObjectGetOwnPropertyDescriptor(o, "constructor");
      if (desc === undefined) continue;
      if (!("value" in desc) || typeof desc.value !== "function") return "[object Object]";
      if (host.isProxy(desc.value)) return "[object Object]";
      const name = ObjectGetOwnPropertyDescriptor(desc.value, "name");
      return name !== undefined && typeof name.value === "string" && name.value !== ""
        ? `#<${name.value}>`
        : "[object Object]";
    }
    return "[object Object]";
  },
  triggerUncaughtException(error) {
    throw error;
  },
};

const symbols = Object.fromEntries(
  [
    "fs_use_promises_symbol", "async_id_symbol", "constructor_key_symbol", "handle_onclose",
    "no_message_symbol", "messaging_deserialize_symbol", "imported_cjs_symbol",
    "messaging_transfer_symbol", "messaging_clone_symbol", "messaging_transfer_list_symbol", "oninit",
    "owner_symbol", "onpskexchange", "resource_symbol", "trigger_async_id_symbol",
    "source_text_module_default_hdo", "vm_context_no_contextify", "vm_dynamic_import_default_internal",
    "vm_dynamic_import_main_context_default", "vm_dynamic_import_missing_flag",
    "vm_dynamic_import_no_callback",
  ].map((name) => [name, Symbol(name)]),
);

const asyncContextFrame = {
  getContinuationPreservedEmbedderData: () => asyncContinuationData,
  setContinuationPreservedEmbedderData: (value) => {
    asyncContinuationData = value;
  },
};

// `timers` binding: `internal/timers` schedules through these fields, and `runNodeTick` drives them. Times are
// `monotonicMs` values, the clock `getLibuvNow` reports.
const timerState = { nextTimerDue: 0, timerRefed: false, callbacks: undefined };
const immediateInfo = new Uint32Array(3);
const timeoutInfo = new Int32Array(1);
const timersBinding = {
  immediateInfo,
  timeoutInfo,
  // Immediate refs are counted in `immediateInfo[1]`, which `runNodeTick` reads directly.
  toggleImmediateRef() {},
  toggleTimerRef(refed) {
    timerState.timerRefed = refed;
  },
  getLibuvNow: () => host.monotonicMs(),
  scheduleTimer(ms) {
    timerState.nextTimerDue = host.monotonicMs() + Math.max(1, ms);
  },
};

function timerCallbacks() {
  timerState.callbacks ??= requireBuiltin("internal/timers").getTimerCallbacks(closeScope);
  return timerState.callbacks;
}

// Native-initiated calls go through the async_hooks trampoline once hooks are enabled. The queued ticks and
// microtasks run afterwards, as Node's InternalCallbackScope does when it closes: `runNative` closes at once,
// `runNativeOpen` leaves the scope open for the caller to close.
function runNativeOpen(fn, ...args) {
  return asyncCallbackTrampoline === undefined
    ? fn(...args)
    : asyncCallbackTrampoline(0, {}, fn, ...args);
}

function runNative(fn, ...args) {
  const result = runNativeOpen(fn, ...args);
  closeScope();
  return result;
}

// `task_queue` binding: `internal/process/task_queues` owns the tick queue. `closeScope` is the native side that
// Node's InternalCallbackScope runs when a callback returns: drain microtasks, then the tick callback if ticks or
// rejections are pending.
const tickInfo = new Uint8Array(2); // [kHasTickScheduled, kHasRejectionToWarn]
let tickCallback;
const taskQueueBinding = {
  tickInfo,
  runMicrotasks: () => host.drainMicrotasks(),
  setTickCallback(fn) {
    tickCallback = fn;
  },
  enqueueMicrotask: (fn) => {
    Promise.resolve().then(fn);
  },
  promiseRejectEvents: {
    kPromiseRejectWithNoHandler: 0,
    kPromiseHandlerAddedAfterReject: 1,
    kPromiseRejectAfterResolved: 2,
    kPromiseResolveAfterResolved: 3,
  },
  setPromiseRejectCallback: (fn) => host.setPromiseRejectCallback(fn),
};

function closeScope() {
  if (tickInfo[0] === 0 && tickInfo[1] === 0) host.drainMicrotasks();
  if (tickInfo[0] !== 0 || tickInfo[1] !== 0) tickCallback();
}

export function runNodeClose() {
  closeScope();
}

const bindings = {
  constants: () => ({ os: { signals }, fs: {}, crypto: {}, zlib: {}, trace: {} }),
  config: () => ({ hasIntl: false, hasInspector: false, noBrowserGlobals: false, bits: 64 }),
  options: () => ({
    getCLIOptionsValues: () => cliOptions,
    getCLIOptionsInfo: () => ({ options: new Map(), aliases: new Map() }),
    getOptionsAsFlags: () => [],
    getEmbedderOptions: () => ({}),
    getEnvOptionsInputType: () => new Map(),
    getNamespaceOptionsInputType: () => new Map(),
  }),
  string_decoder: () => ({
    encodings: ["ascii", "utf8", "base64", "utf16le", "latin1", "hex", "buffer", "base64url"],
  }),
  types: () => types,
  util: () => ({
    constants: {
      ALL_PROPERTIES: 0,
      ONLY_ENUMERABLE: PROPERTY_ONLY_ENUMERABLE,
      kPending: PROMISE_PENDING,
      kFulfilled: PROMISE_FULFILLED,
      kRejected: PROMISE_REJECTED,
    },
    privateSymbols,
    getOwnNonIndexProperties: ownKeysFiltered,
    getPromiseDetails,
    getProxyDetails: () => undefined,
    previewEntries,
    getConstructorName,
    constructSharedArrayBuffer: (size) => new SharedArrayBuffer(size),
    defineLazyProperties,
    sleep: () => {},
    guessHandleType: () => "UNKNOWN",
  }),
  mksnapshot: () => ({
    setSerializeCallback() {},
    setDeserializeCallback() {},
    setDeserializeMainFunction() {},
    isBuildingSnapshotBuffer: new Uint8Array(1),
  }),
  trace_events: () => ({
    trace() {},
    isTraceCategoryEnabled: () => false,
    getCategoryEnabledBuffer: () => new Uint8Array(1),
    setTraceCategoryStateUpdateHandler() {},
  }),
  performance: () => {
    // Milestones are nanoseconds on a wall-clock origin fixed when the loader starts; `now()` is ms from it.
    const originMs = Date.now();
    const milestones = new Float64Array(8).fill(-1);
    milestones[0] = originMs * 1e3;
    milestones[1] = originMs * 1e6;
    milestones[5] = originMs * 1e6;
    return {
      constants: {
        NODE_PERFORMANCE_ENTRY_TYPE_GC: 0,
        NODE_PERFORMANCE_ENTRY_TYPE_HTTP: 1,
        NODE_PERFORMANCE_ENTRY_TYPE_NET: 3,
        NODE_PERFORMANCE_ENTRY_TYPE_DNS: 4,
        NODE_PERFORMANCE_MILESTONE_TIME_ORIGIN_TIMESTAMP: 0,
        NODE_PERFORMANCE_MILESTONE_TIME_ORIGIN: 1,
        NODE_PERFORMANCE_MILESTONE_LOOP_START: 5,
      },
      milestones,
      now: () => Date.now() - originMs,
      observerCounts: new Uint32Array(5),
      loopIdleTime: () => 0,
      installGarbageCollectionTracking() {},
      removeGarbageCollectionTracking() {},
      setupObservers() {},
      markBootstrapComplete() {},
    };
  },
  async_wrap: () => asyncWrap,
  errors: () => errorsBinding,
  task_queue: () => taskQueueBinding,
  symbols: () => symbols,
  async_context_frame: () => asyncContextFrame,
  timers: () => timersBinding,
};

function internalBinding(name) {
  const make = bindings[name];
  if (make === undefined) {
    throw new Error(`No such binding: ${name}`);
  }
  return (cache[name] ??= make());
}
const cache = {};

// `defineLazyProperties(target, id, keys, enumerable)`: each key resolves its builtin on first read.
function defineLazyProperties(target, id, keys, enumerable = true) {
  for (const key of keys) {
    let value;
    let loaded = false;
    Object.defineProperty(target, key, {
      __proto__: null,
      enumerable,
      configurable: true,
      get() {
        if (!loaded) {
          value = requireBuiltin(id)[key];
          loaded = true;
        }
        return value;
      },
      set(next) {
        value = next;
        loaded = true;
      },
    });
  }
}

const process = {
  versions: { node: "24.14.0" },
  pid: host.pid(),
  stderr: { isTTY: false, write: (chunk) => { host.writeStderr(String(chunk)); return true; } },
  env: {},
  platform: "linux",
  argv: [],
  execArgv: [],
  emitWarning() {},
};

const modules = new Map();
let primordials;

function compileWrapper(params, source) {
  return (0, globalThis.eval)(`(function (${params}) {${source}\n})`);
}

function primordialsObject() {
  if (primordials === undefined) {
    primordials = {};
    const source = host.builtinSource("internal/per_context/primordials");
    const run = compileWrapper("exports, primordials, privateSymbols, perIsolateSymbols", source);
    run({}, primordials, privateSymbols, perIsolateSymbols);
  }
  return primordials;
}

// `internal/bootstrap/realm` is Node's module registry; the loader only answers `exists`.
const realm = {
  BuiltinModule: {
    exists: (id) => host.builtinSource(id) !== undefined,
  },
};

function requireBuiltin(id) {
  if (id === "internal/bootstrap/realm") return realm;
  const cached = modules.get(id);
  if (cached !== undefined) return cached.exports;
  const source = host.builtinSource(id);
  if (source === undefined) {
    throw new Error(`Cannot find module '${id}'`);
  }
  const module = { exports: {}, id };
  modules.set(id, module);
  const run = compileWrapper(
    "exports, require, module, process, internalBinding, primordials",
    source,
  );
  run(module.exports, requireBuiltin, module, process, internalBinding, primordialsObject());
  if (id === "internal/async_hooks") internalBinding("async_wrap").setupHooks(module.exports.nativeHooks);
  // Node's bootstrap runs `initializeDebugEnv(NODE_DEBUG)` before user code. `internal/timers` calls `debug()`
  // on every insert, which throws until this runs.
  if (id === "internal/util/debuglog") module.exports.initializeDebugEnv(host.nodeDebugEnv());
  return module.exports;
}

export function loadNodeBuiltin(id) {
  return requireBuiltin(id);
}

// Called by the host once per loop turn. Returns -1 when nothing keeps the loop alive, 0 to run again without
// waiting, or else the milliseconds until the next ref'd timer is due.
export function runNodeTick() {
  const { processImmediate, processTimers } = timerCallbacks();
  const now = host.monotonicMs();
  if (timerState.nextTimerDue !== 0 && timerState.nextTimerDue <= now) {
    // `RunTimers` reads processTimers' expiry before its callback scope closes, so a timer that a microtask schedules
    // from the timer callback is kept.
    const ret = runNativeOpen(processTimers, now);
    timerState.nextTimerDue = ret === 0 ? 0 : Math.abs(ret);
    timerState.timerRefed = ret > 0;
    closeScope();
  }
  if (immediateInfo[0] > 0) runNative(processImmediate);
  if (immediateInfo[1] > 0) return 0;
  if (immediateInfo[0] > 0) return timerState.timerRefed && timerState.nextTimerDue !== 0 ? 0 : -1;
  if (timerState.timerRefed && timerState.nextTimerDue !== 0) {
    return Math.max(0, timerState.nextTimerDue - host.monotonicMs());
  }
  return -1;
}

// Node installs the timer globals as writable, enumerable, configurable data properties, so they are
// defined eagerly with the `timers` exports.
{
  const timers = requireBuiltin("timers");
  for (const key of ["clearImmediate", "clearInterval", "clearTimeout", "setImmediate", "setInterval", "setTimeout"]) {
    Object.defineProperty(globalThis, key, {
      __proto__: null,
      value: timers[key],
      writable: true,
      enumerable: true,
      configurable: true,
    });
  }
}

// Node's `process` global is a replaceable accessor: reads return the process object, writes replace it.
Object.defineProperty(globalThis, "process", {
  __proto__: null,
  get() {
    return process;
  },
  set(value) {
    Object.defineProperty(globalThis, "process", { __proto__: null, value, writable: true, enumerable: false, configurable: true });
  },
  enumerable: false,
  configurable: true,
});

// Node's bootstrap makes `process` an EventEmitter (promise rejections report through `process.emit`) and installs
// `process.nextTick` from the task queue before user code runs.
{
  const EventEmitter = requireBuiltin("events");
  Object.setPrototypeOf(process, EventEmitter.prototype);
  EventEmitter.call(process);
  process._exiting = false;
  process.nextTick = requireBuiltin("internal/process/task_queues").setupTaskQueue().nextTick;
}
