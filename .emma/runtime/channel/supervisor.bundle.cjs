"use strict";
var __create = Object.create;
var __defProp = Object.defineProperty;
var __getOwnPropDesc = Object.getOwnPropertyDescriptor;
var __getOwnPropNames = Object.getOwnPropertyNames;
var __getProtoOf = Object.getPrototypeOf;
var __hasOwnProp = Object.prototype.hasOwnProperty;
var __copyProps = (to, from, except, desc) => {
  if (from && typeof from === "object" || typeof from === "function") {
    for (let key of __getOwnPropNames(from))
      if (!__hasOwnProp.call(to, key) && key !== except)
        __defProp(to, key, { get: () => from[key], enumerable: !(desc = __getOwnPropDesc(from, key)) || desc.enumerable });
  }
  return to;
};
var __toESM = (mod, isNodeMode, target) => (target = mod != null ? __create(__getProtoOf(mod)) : {}, __copyProps(
  // If the importer is in node compatibility mode or this is not an ESM
  // file that has been converted to a CommonJS file using a Babel-
  // compatible transform (i.e. "__esModule" has not been set), then set
  // "default" to the CommonJS "module.exports" for node compatibility.
  isNodeMode || !mod || !mod.__esModule ? __defProp(target, "default", { value: mod, enumerable: true }) : target,
  mod
));

// emma/runtime/channel/supervisor-entry.ts
var import_node_process = __toESM(require("node:process"), 1);

// emma/runtime/channel/upstream/cli/supervisor.ts
var import_node_child_process = require("node:child_process");
var import_node_fs7 = __toESM(require("node:fs"), 1);
var import_node_path4 = __toESM(require("node:path"), 1);

// emma/runtime/channel/upstream/core/internal/store/schema.ts
var EVENT_ORIGINS = /* @__PURE__ */ new Set([
  "cli",
  "api",
  "worker"
]);
function parseEventOrigin(v) {
  if (v === void 0) return void 0;
  if (!EVENT_ORIGINS.has(v)) {
    throw new Error(
      `Invalid origin '${v}'. Must be one of: ${[...EVENT_ORIGINS].join(", ")}`
    );
  }
  return v;
}

// emma/runtime/channel/upstream/core/internal/store/events.ts
var import_node_fs3 = __toESM(require("node:fs"), 1);
var import_promises2 = __toESM(require("node:fs/promises"), 1);

// emma/runtime/channel/upstream/core/internal/store/lock.ts
var import_node_fs = __toESM(require("node:fs"), 1);
var import_node_path = __toESM(require("node:path"), 1);
var DEFAULT_RETRY_INTERVAL_MS = 25;
var DEFAULT_MAX_WAIT_MS = 5e3;
async function acquireLock(lockFile, opts = {}) {
  const interval = opts.retryIntervalMs ?? DEFAULT_RETRY_INTERVAL_MS;
  const deadline = Date.now() + (opts.maxWaitMs ?? DEFAULT_MAX_WAIT_MS);
  import_node_fs.default.mkdirSync(import_node_path.default.dirname(lockFile), { recursive: true });
  while (true) {
    try {
      const fd = import_node_fs.default.openSync(lockFile, "wx");
      import_node_fs.default.writeSync(fd, String(process.pid));
      import_node_fs.default.closeSync(fd);
      return;
    } catch (err) {
      const code = err.code;
      if (code !== "EEXIST" && code !== "EACCES" && code !== "EPERM") throw err;
    }
    if (await checkAndStealStale(lockFile)) continue;
    if (Date.now() >= deadline) {
      throw new Error(
        `Failed to acquire lock ${lockFile} within ${opts.maxWaitMs ?? DEFAULT_MAX_WAIT_MS}ms`
      );
    }
    await sleep(interval);
  }
}
function releaseLock(lockFile) {
  try {
    const content = import_node_fs.default.readFileSync(lockFile, "utf-8").trim();
    if (content === String(process.pid)) {
      import_node_fs.default.unlinkSync(lockFile);
    }
  } catch {
  }
}
async function withLock(lockFile, fn, opts) {
  await acquireLock(lockFile, opts);
  try {
    return await fn();
  } finally {
    releaseLock(lockFile);
  }
}
async function checkAndStealStale(lockFile) {
  let holderPid = 0;
  try {
    holderPid = Number(import_node_fs.default.readFileSync(lockFile, "utf-8").trim());
  } catch {
    return false;
  }
  if (!holderPid || !pidAlive(holderPid)) {
    try {
      import_node_fs.default.unlinkSync(lockFile);
      process.stderr.write(
        `[channel lock] stale lock from dead pid ${holderPid} stolen at ${lockFile}
`
      );
      return true;
    } catch {
      return false;
    }
  }
  return false;
}
function pidAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}
function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

// emma/runtime/channel/upstream/core/internal/store/paths.ts
var import_node_os = __toESM(require("node:os"), 1);
var import_node_path2 = __toESM(require("node:path"), 1);
function channelRoot() {
  const env = process.env.TRELLIS_CHANNEL_ROOT;
  if (env && env.length > 0) return import_node_path2.default.resolve(env);
  return import_node_path2.default.join(import_node_os.default.homedir(), ".trellis", "channels");
}
function projectKey(cwd) {
  const abs = import_node_path2.default.resolve(cwd);
  const slashes = abs.replace(/[\\/_]/g, "-");
  return slashes.replace(/[^A-Za-z0-9.-]/g, "-");
}
function currentProjectKey() {
  const env = process.env.TRELLIS_CHANNEL_PROJECT;
  if (env && env.length > 0) return env;
  return projectKey(process.cwd());
}
function projectDir(project = currentProjectKey()) {
  return import_node_path2.default.join(channelRoot(), project);
}
var SAFE_SEGMENT_RE = /^[A-Za-z0-9._-]+$/;
function isSafeName(name) {
  return name !== "." && name !== ".." && SAFE_SEGMENT_RE.test(name);
}
function assertSafeName(name, kind = "channel") {
  if (!isSafeName(name)) {
    throw new Error(
      `Invalid ${kind} name: ${JSON.stringify(name)}. Names may only contain letters, digits, '.', '_' and '-'.`
    );
  }
}
function channelDir(name, project = currentProjectKey()) {
  assertSafeName(name);
  return import_node_path2.default.join(projectDir(project), name);
}
function eventsPath(name, project = currentProjectKey()) {
  return import_node_path2.default.join(channelDir(name, project), "events.jsonl");
}
function seqSidecarPath(name, project = currentProjectKey()) {
  return import_node_path2.default.join(channelDir(name, project), ".seq");
}
function lockPath(name, project = currentProjectKey()) {
  return import_node_path2.default.join(channelDir(name, project), `${name}.lock`);
}
function workerFile(name, worker, suffix, project = currentProjectKey()) {
  assertSafeName(worker, "worker");
  return import_node_path2.default.join(channelDir(name, project), `${worker}.${suffix}`);
}

// emma/runtime/channel/upstream/core/internal/store/seq.ts
var import_node_fs2 = __toESM(require("node:fs"), 1);
var import_promises = __toESM(require("node:fs/promises"), 1);
var import_node_path3 = __toESM(require("node:path"), 1);
var READ_TAIL_BYTES = 4096;
var TAIL_SCAN_CHUNK = 64 * 1024;
function parseSidecar(text) {
  const trimmed = text.trim();
  if (!trimmed) return null;
  if (!/^[0-9]+$/.test(trimmed)) return null;
  const n = Number(trimmed);
  if (!Number.isFinite(n) || n < 0) return null;
  return n;
}
async function readSidecar(sidecarPath) {
  if (!import_node_fs2.default.existsSync(sidecarPath)) return null;
  try {
    const text = await import_promises.default.readFile(sidecarPath, "utf-8");
    return parseSidecar(text);
  } catch {
    return null;
  }
}
async function readLastJsonlSeq(jsonlPath) {
  if (!import_node_fs2.default.existsSync(jsonlPath)) return 0;
  let stat;
  try {
    stat = await import_promises.default.stat(jsonlPath);
  } catch {
    return 0;
  }
  if (stat.size === 0) return 0;
  const seqFromBuffer = (buf) => {
    const text2 = buf.toString("utf-8");
    const lines = text2.split("\n");
    for (let i = lines.length - 1; i >= 0; i--) {
      const line = lines[i].trim();
      if (!line) continue;
      try {
        const parsed = JSON.parse(line);
        if (typeof parsed.seq === "number" && Number.isFinite(parsed.seq)) {
          return parsed.seq;
        }
      } catch {
        continue;
      }
    }
    return null;
  };
  const tailLen = Math.min(stat.size, READ_TAIL_BYTES);
  const fh = await import_promises.default.open(jsonlPath, "r");
  try {
    const buf = Buffer.alloc(tailLen);
    await fh.read(buf, 0, tailLen, stat.size - tailLen);
    let usable = buf;
    if (stat.size > tailLen) {
      const firstNewline = buf.indexOf(10);
      usable = firstNewline >= 0 ? buf.subarray(firstNewline + 1) : Buffer.alloc(0);
    }
    if (usable.length > 0) {
      const found2 = seqFromBuffer(usable);
      if (found2 !== null) return found2;
    }
  } finally {
    await fh.close();
  }
  const text = await import_promises.default.readFile(jsonlPath, "utf-8");
  const found = seqFromBuffer(Buffer.from(text));
  if (found !== null) return found;
  if (text.split("\n").some((line) => line.trim() !== "")) {
    throw new Error(`Unable to recover channel seq from ${jsonlPath}`);
  }
  return 0;
}
async function truncateIncompleteTail(jsonlPath) {
  if (!import_node_fs2.default.existsSync(jsonlPath)) return;
  const fh = await import_promises.default.open(jsonlPath, "r+");
  try {
    const stat = await fh.stat();
    if (stat.size === 0) return;
    const lastByte = Buffer.alloc(1);
    await fh.read(lastByte, 0, 1, stat.size - 1);
    if (lastByte[0] === 10) return;
    let offset = stat.size;
    while (offset > 0) {
      const start = Math.max(0, offset - TAIL_SCAN_CHUNK);
      const length = offset - start;
      const buf = Buffer.alloc(length);
      await fh.read(buf, 0, length, start);
      const newline = buf.lastIndexOf(10);
      if (newline >= 0) {
        await fh.truncate(start + newline + 1);
        return;
      }
      offset = start;
    }
    await fh.truncate(0);
  } finally {
    await fh.close();
  }
}
async function reconcileSeq(jsonlPath, sidecarPath) {
  const sidecar = await readSidecar(sidecarPath);
  const jsonlTail = await readLastJsonlSeq(jsonlPath);
  const last = jsonlTail;
  if (sidecar !== last) {
    await writeSidecar(sidecarPath, last);
  }
  return last;
}
async function writeSidecar(sidecarPath, seq) {
  await import_promises.default.mkdir(import_node_path3.default.dirname(sidecarPath), { recursive: true });
  const tmp = `${sidecarPath}.tmp.${process.pid}.${Date.now()}`;
  await import_promises.default.writeFile(tmp, `${seq}
`, "utf-8");
  await import_promises.default.rename(tmp, sidecarPath);
}

// emma/runtime/channel/upstream/core/internal/store/events.ts
function isThreadEvent(ev) {
  return ev.kind === "thread" && typeof ev.thread === "string";
}
async function ensureChannelDir(name, project) {
  const dir = channelDir(name, project);
  await import_promises2.default.mkdir(dir, { recursive: true, mode: 448 });
  return dir;
}
async function appendEvent(name, partial, project) {
  validateEventBase(partial);
  await ensureChannelDir(name, project);
  const jsonl = eventsPath(name, project);
  const sidecar = seqSidecarPath(name, project);
  return withLock(lockPath(name, project), async () => {
    await truncateIncompleteTail(jsonl);
    const existing = findIdempotentEvent(jsonl, partial);
    if (existing !== void 0) return existing;
    const lastSeq = await reconcileSeq(jsonl, sidecar);
    const event = {
      ...partial,
      seq: lastSeq + 1,
      ts: partial.ts ?? (/* @__PURE__ */ new Date()).toISOString()
    };
    await import_promises2.default.appendFile(jsonl, JSON.stringify(event) + "\n", "utf-8");
    await writeSidecar(sidecar, event.seq);
    return event;
  });
}
function findIdempotentEvent(file, partial) {
  const key = partial.idempotencyKey;
  if (key === void 0) return void 0;
  for (const ev of readAllEvents(file)) {
    if (ev.idempotencyKey !== key) continue;
    if (ev.kind !== partial.kind) {
      throw new Error(
        `Idempotency key '${key}' was already used for ${ev.kind}; cannot reuse it for ${partial.kind}`
      );
    }
    return ev;
  }
  return void 0;
}
function validateEventBase(partial) {
  const key = partial.idempotencyKey;
  if (key?.trim().length === 0) {
    throw new Error("idempotencyKey must be a non-empty string");
  }
  const origin = partial.origin;
  if (origin !== void 0) {
    parseEventOrigin(typeof origin === "string" ? origin : String(origin));
  }
  const meta = partial.meta;
  if (meta !== void 0 && (meta === null || typeof meta !== "object" || Array.isArray(meta))) {
    throw new Error("meta must be a plain JSON object");
  }
}
function readAllEvents(file) {
  if (!import_node_fs3.default.existsSync(file)) return [];
  const text = import_node_fs3.default.readFileSync(file, "utf-8");
  const events = [];
  for (const line of text.split("\n")) {
    if (!line.trim()) continue;
    try {
      events.push(JSON.parse(line));
    } catch {
      continue;
    }
  }
  return events;
}

// emma/runtime/channel/upstream/core/internal/store/inbox.ts
var DEFAULT_INBOX_POLICY = "explicitOnly";
function toList(to) {
  if (to === void 0) return [];
  return Array.isArray(to) ? to : [to];
}
function matchesInboxPolicy(ev, workerId, policy) {
  if (ev.kind !== "message") return false;
  if (ev.by === workerId) return false;
  const targets = toList(ev.to);
  if (targets.length > 0) return targets.includes(workerId);
  return policy === "broadcastAndExplicit";
}

// emma/runtime/channel/upstream/core/internal/store/filter.ts
var MEANINGFUL_EVENT_KINDS = /* @__PURE__ */ new Set([
  "create",
  "join",
  "leave",
  "message",
  "thread",
  "context",
  "channel",
  "spawned",
  "killed",
  "respawned",
  "done",
  "error"
]);
function matchesKind(evKind, filterKind) {
  if (filterKind === void 0) return true;
  if (typeof filterKind === "string") return evKind === filterKind;
  if (filterKind.length === 0) return true;
  return filterKind.includes(evKind);
}
function matchesEventFilter(ev, filter) {
  if (filter.self && ev.by === filter.self) return false;
  const hasExplicitKind = filter.kind !== void 0 && (typeof filter.kind === "string" || filter.kind.length > 0);
  if (!filter.includeNonMeaningful && !hasExplicitKind && !MEANINGFUL_EVENT_KINDS.has(ev.kind)) {
    return false;
  }
  if (!filter.includeProgress && ev.kind === "progress") return false;
  if (!matchesKind(ev.kind, filter.kind)) return false;
  if (filter.thread !== void 0) {
    if (!isThreadEvent(ev)) return false;
    if (ev.thread !== filter.thread) return false;
  }
  if (filter.action !== void 0) {
    if (!isThreadEvent(ev)) return false;
    if (ev.action !== filter.action) return false;
  }
  if (filter.from && filter.from.length > 0) {
    if (!filter.from.includes(ev.by)) return false;
  }
  if (filter.to) {
    const evTo = ev.to;
    if (filter.to === "exclusive") {
      if (!evTo) return false;
    } else {
      if (!evTo) return true;
      if (Array.isArray(evTo)) return evTo.includes(filter.to);
      return evTo === filter.to;
    }
  }
  return true;
}

// emma/runtime/channel/upstream/core/internal/store/watch.ts
var import_node_fs4 = __toESM(require("node:fs"), 1);
var import_node_string_decoder = require("node:string_decoder");
async function readNewEvents(filePath, state) {
  if (!import_node_fs4.default.existsSync(filePath)) {
    state.byteOffset = 0;
    state.carry = "";
    state.decoder = new import_node_string_decoder.StringDecoder("utf8");
    return [];
  }
  const stat = await import_node_fs4.default.promises.stat(filePath);
  if (stat.size < state.byteOffset) {
    state.byteOffset = 0;
    state.carry = "";
    state.decoder = new import_node_string_decoder.StringDecoder("utf8");
  }
  if (stat.size <= state.byteOffset) return [];
  const fh = await import_node_fs4.default.promises.open(filePath, "r");
  try {
    const length = stat.size - state.byteOffset;
    const buf = Buffer.alloc(length);
    await fh.read(buf, 0, length, state.byteOffset);
    state.byteOffset = stat.size;
    const text = state.carry + state.decoder.write(buf);
    const lines = text.split("\n");
    state.carry = lines.pop() ?? "";
    const events = [];
    for (const line of lines) {
      const t = line.trim();
      if (!t) continue;
      try {
        events.push(JSON.parse(t));
      } catch {
        continue;
      }
    }
    return events;
  } finally {
    await fh.close();
  }
}
async function* watchEvents(channelName2, filter, opts = {}) {
  const file = eventsPath(channelName2, opts.project);
  if (!import_node_fs4.default.existsSync(channelDir(channelName2, opts.project))) {
    await import_node_fs4.default.promises.mkdir(channelDir(channelName2, opts.project), {
      recursive: true
    });
  }
  let initialOffset = 0;
  if (!opts.fromStart && opts.sinceSeq === void 0) {
    try {
      if (import_node_fs4.default.existsSync(file)) {
        initialOffset = (await import_node_fs4.default.promises.stat(file)).size;
      }
    } catch {
      initialOffset = 0;
    }
  }
  const state = {
    byteOffset: initialOffset,
    carry: "",
    decoder: new import_node_string_decoder.StringDecoder("utf8")
  };
  const sinceSeq = opts.sinceSeq;
  let resolveNext = null;
  const wake = () => {
    if (resolveNext) {
      const r = resolveNext;
      resolveNext = null;
      r();
    }
  };
  let watcher = null;
  try {
    watcher = import_node_fs4.default.watch(channelDir(channelName2, opts.project), () => wake());
    watcher.on("error", () => {
      try {
        watcher?.close();
      } catch {
      }
      watcher = null;
      wake();
    });
  } catch {
  }
  const poll = setInterval(wake, 200);
  const abortHandler = () => wake();
  opts.signal?.addEventListener("abort", abortHandler);
  try {
    while (true) {
      if (opts.signal?.aborted) return;
      const fresh = await readNewEvents(file, state);
      for (const ev of fresh) {
        if (sinceSeq !== void 0 && ev.seq <= sinceSeq) continue;
        if (matchesEventFilter(ev, filter)) yield ev;
        if (opts.signal?.aborted) return;
      }
      await new Promise((resolve) => {
        resolveNext = resolve;
      });
    }
  } finally {
    clearInterval(poll);
    try {
      watcher?.close();
    } catch {
    }
    opts.signal?.removeEventListener("abort", abortHandler);
  }
}

// emma/runtime/channel/adapters/pi.ts
var MAX_PROGRESS_TEXT = 8192;
function isRecord(value) {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}
function stringValue(value) {
  return typeof value === "string" && value.length > 0 ? value : void 0;
}
function bounded(value) {
  if (typeof value !== "string" || value.length === 0) return void 0;
  return value.length <= MAX_PROGRESS_TEXT ? value : `${value.slice(0, MAX_PROGRESS_TEXT)}
[truncated]`;
}
function parseLine(line) {
  try {
    const parsed = JSON.parse(line.trim());
    return isRecord(parsed) ? parsed : void 0;
  } catch {
    return void 0;
  }
}
function textFromContent(content) {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content.filter(isRecord).filter((part) => part.type === "text" && typeof part.text === "string").map((part) => String(part.text)).join("\n").trim();
}
function nextRequest(ctx, command, payload = {}, nonTerminalReject = false) {
  const id = `emma-channel-${++ctx.nextId}`;
  let resolve;
  let reject;
  const response = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  ctx.pending.set(id, { command, nonTerminalReject, resolve, reject });
  return {
    id,
    line: `${JSON.stringify({ id, type: command, ...payload })}
`,
    response
  };
}
function acceptedWaiter() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { resolve, reject, promise };
}
function withTimeout(promise, timeoutMs, message) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(message)), timeoutMs);
    timer.unref?.();
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error) => {
        clearTimeout(timer);
        reject(error);
      }
    );
  });
}
function promptRequest(ctx, message, options = {}) {
  const req = nextRequest(
    ctx,
    "prompt",
    {
      message,
      ...options.streamingBehavior ? { streamingBehavior: options.streamingBehavior } : {}
    },
    options.nonTerminalReject === true
  );
  ctx.activePromptId = req.id;
  ctx.accepted.set(req.id, acceptedWaiter());
  void req.response.catch(() => void 0);
  return req.line;
}
function responseResult(event, ctx) {
  const id = stringValue(event.id);
  if (!id) return { events: [] };
  const pending = ctx.pending.get(id);
  if (!pending) return { events: [] };
  ctx.pending.delete(id);
  if (event.success !== true) {
    const message = stringValue(event.error) ?? stringValue(isRecord(event.data) ? event.data.error : void 0) ?? `${pending.command} rejected by Pi RPC`;
    const error = new Error(message);
    pending.reject(error);
    const accepted = ctx.accepted.get(id);
    accepted?.reject(error);
    ctx.accepted.delete(id);
    if (ctx.activePromptId === id) ctx.activePromptId = void 0;
    if (pending.nonTerminalReject) {
      return {
        events: [
          {
            kind: "progress",
            payload: {
              provider: "pi",
              detail: { phase: "rejected", requestId: id, message }
            }
          }
        ]
      };
    }
    return {
      events: [
        {
          kind: "error",
          payload: {
            message,
            provider: "pi",
            detail: { phase: "rejected", requestId: id }
          }
        }
      ]
    };
  }
  pending.resolve(event);
  if (pending.command === "get_state") {
    const data = isRecord(event.data) ? event.data : {};
    ctx.sessionFile = stringValue(data.sessionFile);
    ctx.sessionId = stringValue(data.sessionId);
    ctx.model = stringValue(isRecord(data.model) ? data.model.id : void 0);
    ctx.ready = true;
    return {
      events: [],
      ...ctx.sessionFile ? { side: { persistSessionId: ctx.sessionFile } } : {}
    };
  }
  if (pending.command === "prompt") {
    ctx.accepted.get(id)?.resolve(id);
    ctx.accepted.delete(id);
    return {
      events: [
        {
          kind: "progress",
          payload: {
            detail: { phase: "accepted", requestId: id }
          }
        }
      ]
    };
  }
  return { events: [] };
}
function createPiRpcCtx() {
  return {
    nextId: 0,
    pending: /* @__PURE__ */ new Map(),
    accepted: /* @__PURE__ */ new Map(),
    ready: false,
    finalText: ""
  };
}
function buildPiRpcArgs(view) {
  const args = [
    "--mode",
    "rpc",
    "--extension",
    view.workerExtension,
    "--session-dir",
    view.sessionDir,
    "--name",
    "emma-channel-worker"
  ];
  if (view.resume) args.push("--session", view.resume);
  if (view.model) args.push("--model", view.model);
  if (view.thinking) args.push("--thinking", view.thinking);
  args.push("--tools", [.../* @__PURE__ */ new Set([...view.tools, "channel_send"])].join(","));
  return args;
}
function parsePiRpcLine(line, ctx) {
  const event = parseLine(line);
  if (!event) return { events: [] };
  const type = stringValue(event.type);
  if (type === "response") return responseResult(event, ctx);
  if (type === "agent_start") {
    return {
      events: [{ kind: "progress", payload: { detail: { phase: "running" } } }]
    };
  }
  if (type === "message_update") {
    const update = isRecord(event.assistantMessageEvent) ? event.assistantMessageEvent : {};
    const delta = bounded(update.delta) ?? bounded(update.content);
    const updateType = stringValue(update.type) ?? "message_update";
    return {
      events: [
        {
          kind: "progress",
          payload: {
            detail: {
              phase: "streaming",
              type: updateType,
              ...delta ? { delta } : {}
            }
          }
        }
      ]
    };
  }
  if (type === "tool_execution_start" || type === "tool_execution_end") {
    return {
      events: [
        {
          kind: "progress",
          payload: {
            detail: {
              phase: type === "tool_execution_start" ? "tool_start" : "tool_end",
              toolName: stringValue(event.toolName) ?? "tool",
              ...stringValue(event.toolCallId) ? { toolCallId: stringValue(event.toolCallId) } : {},
              ...type === "tool_execution_end" ? { isError: event.isError === true } : {}
            }
          }
        }
      ]
    };
  }
  if (type === "message_end" && isRecord(event.message)) {
    const message = event.message;
    if (message.role === "assistant") {
      const value = textFromContent(message.content);
      if (value) ctx.finalText = value;
      if (isRecord(message.usage)) ctx.usage = message.usage;
      ctx.model = stringValue(message.model) ?? ctx.model;
    }
    return { events: [] };
  }
  if (type === "agent_settled") {
    const requestId = ctx.activePromptId;
    ctx.activePromptId = void 0;
    return {
      events: [
        {
          kind: "done",
          payload: {
            text: ctx.finalText,
            provider: "pi",
            ...ctx.model ? { model: ctx.model } : {},
            ...ctx.usage ? { usage: ctx.usage } : {},
            detail: {
              phase: "settled",
              ...requestId ? { requestId } : {}
            }
          }
        }
      ]
    };
  }
  return { events: [] };
}
var piAdapter = {
  provider: "pi",
  buildArgs: buildPiRpcArgs,
  createCtx: createPiRpcCtx,
  async handshake({ child, ctx }) {
    const req = nextRequest(ctx, "get_state");
    child.stdin.write(req.line);
    await withTimeout(
      req.response,
      3e4,
      "Pi RPC get_state timed out"
    );
    if (!ctx.sessionFile) {
      throw new Error("Pi RPC get_state did not return a persistent session file");
    }
  },
  isReady(ctx) {
    return ctx.ready;
  },
  parseLine: parsePiRpcLine,
  encodeUserMessage(text, ctx, delivery) {
    ctx.finalText = "";
    ctx.usage = void 0;
    const marked = delivery ? `<!-- emma-channel-delivery:${delivery.inputSeq} -->
${text}` : text;
    return promptRequest(ctx, marked);
  },
  encodeSteerMessage(text, ctx, delivery) {
    if (!delivery.active) {
      ctx.finalText = "";
      ctx.usage = void 0;
    }
    const marked = `<!-- emma-channel-steer:${delivery.inputSeq} -->
${text}`;
    return promptRequest(ctx, marked, {
      ...delivery.active ? { streamingBehavior: "steer" } : {},
      nonTerminalReject: true
    });
  },
  encodeInterruptMessage(text, ctx) {
    const abort = nextRequest(ctx, "abort");
    void abort.response.catch(() => void 0);
    return `${abort.line}${promptRequest(ctx, text)}`;
  },
  async waitForAccepted(ctx, timeoutMs = 3e4) {
    const id = ctx.activePromptId;
    if (!id) throw new Error("No active Pi RPC prompt awaiting acceptance");
    const waiter = ctx.accepted.get(id);
    if (!waiter) return id;
    return withTimeout(
      waiter.promise,
      timeoutMs,
      "Pi RPC prompt acceptance timed out"
    );
  }
};

// emma/runtime/channel/adapters/index.ts
function getAdapter(provider = "pi") {
  if (provider !== "pi") {
    throw new Error(`Unsupported Emma Channel provider: ${String(provider)}`);
  }
  return piAdapter;
}

// emma/runtime/channel/upstream/cli/supervisor/idle.ts
function scheduleSupervisorIdleTimer(args) {
  const { idleTimeoutMs, shutdown, isChildExited, log } = args;
  if (idleTimeoutMs <= 0) {
    return {
      reset: () => void 0,
      pause: () => void 0,
      cancel: () => void 0
    };
  }
  let timer;
  let cancelled = false;
  const clear = () => {
    if (timer) {
      clearTimeout(timer);
      timer = void 0;
    }
  };
  const fire = () => {
    timer = void 0;
    if (cancelled) return;
    if (shutdown.isShuttingDown() || isChildExited()) {
      return;
    }
    log.write(
      `[supervisor] idle timeout ${idleTimeoutMs}ms reached, requesting shutdown
`
    );
    void shutdown.request("SIGTERM", "idle-timeout");
  };
  const start = () => {
    if (cancelled) return;
    clear();
    timer = setTimeout(fire, idleTimeoutMs);
    timer.unref?.();
  };
  start();
  return {
    reset: start,
    pause: clear,
    cancel: () => {
      cancelled = true;
      clear();
    }
  };
}

// emma/runtime/channel/upstream/cli/supervisor/inbox.ts
var import_node_fs5 = __toESM(require("node:fs"), 1);
var STEER_RETRY_INITIAL_MS = 100;
var STEER_RETRY_MAX_MS = 2e3;
async function runInboxWatcher(args) {
  const { channelName: channelName2, workerName: workerName2, adapter, ctx, child, signal } = args;
  const inboxPolicy = args.inboxPolicy ?? DEFAULT_INBOX_POLICY;
  let cursor = readInboxCursor(channelName2, workerName2);
  for await (const ev of watchEvents(
    channelName2,
    {
      self: workerName2,
      // ignore our own events
      kind: ["message", "interrupt_requested"]
    },
    // First run with cursor=0 reads backlog from start; subsequent runs
    // use sinceSeq to skip already-processed events. Both cases tail
    // future events normally.
    { signal, sinceSeq: cursor, fromStart: cursor === 0 ? true : void 0 }
  )) {
    if (signal.aborted) return;
    if (ev.kind === "message") {
      if (!matchesInboxPolicy(ev, workerName2, inboxPolicy)) continue;
    } else if (ev.worker !== workerName2) {
      continue;
    }
    const text = (ev.text ?? "").trim();
    const interruptText = (ev.message ?? "").trim();
    const isInterrupt = ev.kind === "interrupt_requested";
    const isSteer = ev.kind === "message" && ev.meta?.emmaDelivery === "steer";
    if (!text && (!isInterrupt || !interruptText)) continue;
    if (!adapter.isReady(ctx)) {
      const deadline = Date.now() + 6e4;
      while (!adapter.isReady(ctx) && (isSteer || Date.now() < deadline) && !signal.aborted) {
        await sleep2(25);
      }
      if (!adapter.isReady(ctx)) {
        if (isSteer) return;
        cursor = ev.seq;
        writeInboxCursor(channelName2, workerName2, cursor);
        continue;
      }
    }
    if (!isInterrupt && !isSteer) {
      await waitForActiveTurnToFinish(args.turnTracker, signal);
      if (signal.aborted) return;
    }
    if (isInterrupt) {
      const aborted = args.turnTracker?.abortCurrent();
      if (aborted) {
        await appendEvent(channelName2, {
          kind: "turn_finished",
          by: workerName2,
          worker: workerName2,
          inputSeq: aborted.inputSeq,
          turnId: aborted.turnId,
          outcome: "aborted"
        });
      }
      await appendEvent(channelName2, {
        kind: "interrupted",
        by: workerName2,
        worker: workerName2,
        ...aborted?.turnId ? { turnId: aborted.turnId } : {},
        reason: "user",
        method: "stdin",
        outcome: aborted ? "interrupted" : "no-active-turn"
      });
      if (args.turnTracker && !aborted) {
        cursor = ev.seq;
        writeInboxCursor(channelName2, workerName2, cursor);
        continue;
      }
    }
    let retryMs = STEER_RETRY_INITIAL_MS;
    while (!signal.aborted) {
      const steerActive = isSteer && Boolean(args.turnTracker?.current());
      let turn = steerActive ? void 0 : args.turnTracker?.begin(ev.seq);
      try {
        if (turn) {
          await appendEvent(channelName2, {
            kind: "turn_started",
            by: workerName2,
            worker: workerName2,
            inputSeq: ev.seq,
            turnId: turn.turnId
          });
        }
        child.stdin.write(
          isInterrupt ? adapter.encodeInterruptMessage(interruptText, ctx) : isSteer ? adapter.encodeSteerMessage(text, ctx, {
            inputSeq: ev.seq,
            active: steerActive
          }) : adapter.encodeUserMessage(text, ctx, { inputSeq: ev.seq })
        );
        if (!isInterrupt && adapter.waitForAccepted) {
          await adapter.waitForAccepted(ctx);
        }
        cursor = ev.seq;
        writeInboxCursor(channelName2, workerName2, cursor);
        break;
      } catch {
        if (turn) {
          args.turnTracker?.finish();
          await appendEvent(channelName2, {
            kind: "turn_finished",
            by: workerName2,
            worker: workerName2,
            inputSeq: turn.inputSeq,
            turnId: turn.turnId,
            outcome: "aborted"
          }).catch(() => void 0);
          turn = void 0;
        }
        if (isSteer && !signal.aborted) {
          await sleep2(retryMs);
          retryMs = Math.min(retryMs * 2, STEER_RETRY_MAX_MS);
          continue;
        }
        return;
      }
    }
  }
}
function readInboxCursor(channelName2, workerName2) {
  try {
    const raw = import_node_fs5.default.readFileSync(
      workerFile(channelName2, workerName2, "inbox-cursor"),
      "utf-8"
    );
    const n = Number(raw.trim());
    return Number.isFinite(n) && n > 0 ? n : 0;
  } catch {
    return 0;
  }
}
function writeInboxCursor(channelName2, workerName2, seq) {
  try {
    import_node_fs5.default.writeFileSync(
      workerFile(channelName2, workerName2, "inbox-cursor"),
      String(seq),
      "utf-8"
    );
  } catch {
  }
}
function sleep2(ms) {
  return new Promise((r) => setTimeout(r, ms));
}
async function waitForActiveTurnToFinish(turnTracker, signal) {
  while (turnTracker?.current() && !signal.aborted) {
    await sleep2(25);
  }
}

// emma/runtime/channel/upstream/cli/supervisor/shutdown.ts
function createShutdown(args) {
  const {
    channelName: channelName2,
    workerName: workerName2,
    log,
    getChild,
    graceMs,
    timeoutMs,
    idleTimeoutMs
  } = args;
  let shutdownReason = null;
  let requestSignal = null;
  let terminalEmitted = false;
  let killedPromise = null;
  const childStillRunning = (child) => child.exitCode === null && child.signalCode === null;
  const startKillLadder = (child) => {
    try {
      child.stdin.end();
    } catch {
    }
    setTimeout(() => {
      if (childStillRunning(child)) {
        log.write(`[supervisor] grace expired, SIGTERM worker
`);
        try {
          child.kill("SIGTERM");
        } catch {
        }
        setTimeout(() => {
          if (childStillRunning(child)) {
            log.write(`[supervisor] still alive, SIGKILL worker
`);
            try {
              child.kill("SIGKILL");
            } catch {
            }
          }
        }, graceMs);
      }
    }, graceMs);
  };
  const writeKilled = async (reason, signal) => {
    await appendEvent(channelName2, {
      kind: "killed",
      by: `supervisor:${workerName2}`,
      reason,
      signal,
      ...reason === "timeout" && timeoutMs ? { timeout_ms: timeoutMs } : {},
      ...reason === "idle-timeout" && idleTimeoutMs ? { idle_timeout_ms: idleTimeoutMs } : {}
    });
  };
  const claim = (reason) => {
    if (shutdownReason) return false;
    shutdownReason = reason;
    return true;
  };
  const request = async (signal, reason) => {
    if (killedPromise) {
      await killedPromise.catch(() => void 0);
      return;
    }
    shutdownReason ??= reason;
    requestSignal ??= signal;
    log.write(
      `[supervisor] shutting down worker (reason=${shutdownReason}, signal=${requestSignal})
`
    );
    startKillLadder(getChild());
    killedPromise = writeKilled(shutdownReason, requestSignal);
    await killedPromise;
  };
  const finalizeOnExit = async (code, signal) => {
    log.write(
      `[supervisor] worker exit code=${code ?? "null"} signal=${signal ?? "null"}
`
    );
    if (!terminalEmitted && shutdownReason === null) {
      terminalEmitted = true;
      if (code === 0) {
        await appendEvent(channelName2, {
          kind: "done",
          by: workerName2,
          synthesized: true,
          exit_code: code
        });
      } else {
        await appendEvent(channelName2, {
          kind: "error",
          by: workerName2,
          message: `worker exited without terminal event (code=${code ?? "null"}, signal=${signal ?? "null"})`,
          synthesized: true,
          exit_code: code,
          exit_signal: signal
        });
      }
    }
    if (killedPromise) await killedPromise.catch(() => void 0);
  };
  return {
    request,
    claim,
    isShuttingDown: () => shutdownReason !== null,
    reason: () => shutdownReason,
    markTerminalEmitted: () => {
      terminalEmitted = true;
    },
    hasTerminalEvent: () => terminalEmitted,
    finalizeOnExit,
    awaitFinalize: () => killedPromise ?? Promise.resolve()
  };
}

// emma/runtime/channel/upstream/cli/supervisor/stdout.ts
var import_node_fs6 = __toESM(require("node:fs"), 1);
function createStdoutDrainControl() {
  let resolveProcessLines;
  const processLines = new Promise((resolve) => {
    resolveProcessLines = resolve;
  });
  const controller = new AbortController();
  return {
    processLines,
    signal: controller.signal,
    allowProcessing: () => resolveProcessLines(true),
    discard: () => {
      resolveProcessLines(false);
      controller.abort();
    },
    abortReading: () => controller.abort()
  };
}
function pumpStdout(stream, onLine, onError, signal) {
  let buf = "";
  let queue = Promise.resolve();
  let pending = 0;
  let paused = false;
  let finished = false;
  const pauseForBackpressure = () => {
    if (!paused) {
      stream.pause();
      paused = true;
    }
  };
  const resumeIfDrained = () => {
    if (paused && pending === 0) {
      paused = false;
      stream.resume();
    }
  };
  const enqueue = (line) => {
    pending += 1;
    pauseForBackpressure();
    queue = queue.then(async () => {
      try {
        await onLine(line);
      } catch (err) {
        if (onError) {
          try {
            await onError(
              err instanceof Error ? err : new Error(String(err))
            );
          } catch {
          }
        }
      } finally {
        pending -= 1;
        resumeIfDrained();
      }
    }).catch(() => void 0);
  };
  const onData = (chunk) => {
    buf += chunk.toString("utf-8");
    let nl;
    while ((nl = buf.indexOf("\n")) !== -1) {
      const line = buf.slice(0, nl);
      buf = buf.slice(nl + 1);
      if (line.trim()) {
        enqueue(line);
      }
    }
  };
  let resolveFinished;
  const streamFinished = new Promise((resolve) => {
    resolveFinished = resolve;
  });
  const finish = () => {
    if (finished) return;
    finished = true;
    stream.off("data", onData);
    stream.off("end", finish);
    stream.off("close", finish);
    signal?.removeEventListener("abort", finish);
    if (buf.trim()) {
      enqueue(buf);
    }
    buf = "";
    resolveFinished();
  };
  stream.on("data", onData);
  stream.once("end", finish);
  stream.once("close", finish);
  signal?.addEventListener("abort", finish, { once: true });
  if (signal?.aborted || stream.readableEnded || stream.closed || stream.destroyed) {
    queueMicrotask(finish);
  }
  return streamFinished.then(() => queue);
}
async function applyParseResult(channelName2, workerName2, result, child, shutdown, turnTracker) {
  for (const ev of result.events) {
    if (ev.kind === "done" || ev.kind === "error") {
      shutdown.markTerminalEmitted();
    }
    await appendEvent(channelName2, {
      kind: ev.kind,
      by: workerName2,
      ...ev.payload ?? {}
    });
    if (ev.kind === "done" || ev.kind === "error") {
      const turn = turnTracker?.finish();
      if (turn) {
        const outcome = ev.kind === "done" ? "done" : "error";
        await appendEvent(channelName2, {
          kind: "turn_finished",
          by: workerName2,
          worker: workerName2,
          inputSeq: turn.inputSeq,
          turnId: turn.turnId,
          outcome
        });
      }
    }
  }
  if (result.side) {
    const { reply, persistSessionId, persistThreadId } = result.side;
    if (persistSessionId) {
      import_node_fs6.default.writeFileSync(
        workerFile(channelName2, workerName2, "session-id"),
        persistSessionId
      );
    }
    if (persistThreadId) {
      import_node_fs6.default.writeFileSync(
        workerFile(channelName2, workerName2, "thread-id"),
        persistThreadId
      );
    }
    if (reply) {
      for (const r of reply) {
        try {
          child.stdin.write(r);
        } catch {
        }
      }
    }
  }
}
function startStdoutPump(args) {
  const {
    channelName: channelName2,
    workerName: workerName2,
    child,
    adapter,
    adapterCtx,
    log,
    shutdown,
    turnTracker,
    processLines,
    signal
  } = args;
  const drained = pumpStdout(
    child.stdout,
    async (line) => {
      if (processLines && !await processLines) return;
      log.write(line + "\n");
      const result = adapter.parseLine(line, adapterCtx);
      await applyParseResult(
        channelName2,
        workerName2,
        result,
        child,
        shutdown,
        turnTracker
      );
    },
    async (err) => {
      log.write(`[supervisor] stdout line handler failed: ${err.message}
`);
      await appendEvent(channelName2, {
        kind: "error",
        by: `supervisor:${workerName2}`,
        message: `stdout pipeline error: ${err.message}`
      }).catch(() => void 0);
    },
    signal
  );
  return processLines ? Promise.all([drained, processLines]).then(() => void 0) : drained;
}

// emma/runtime/channel/upstream/cli/supervisor/turns.ts
var TurnTracker = class {
  #turns = [];
  #hooks;
  constructor(hooks = {}) {
    this.#hooks = hooks;
  }
  begin(inputSeq) {
    const wasIdle = this.#turns.length === 0;
    const turn = {
      inputSeq,
      turnId: `msg:${inputSeq}`
    };
    this.#turns.push(turn);
    if (wasIdle) this.#hooks.onIdleExit?.();
    return turn;
  }
  finish() {
    const turn = this.#turns.pop();
    if (turn && this.#turns.length === 0) this.#hooks.onIdleEnter?.();
    return turn;
  }
  abortCurrent() {
    const turn = this.#turns.pop();
    if (turn && this.#turns.length === 0) this.#hooks.onIdleEnter?.();
    return turn;
  }
  current() {
    return this.#turns.at(-1);
  }
};

// emma/runtime/channel/upstream/cli/supervisor/warning.ts
var SUPERVISOR_TIMEOUT_WARNING_REMAINING_MS = 5 * 6e4;
function scheduleSupervisorTimeoutWarning(args) {
  const { channelName: channelName2, workerName: workerName2, timeoutMs, shutdown, isChildExited, log } = args;
  if (timeoutMs <= 0) return () => void 0;
  const warnBeforeMs = args.warnBeforeMs ?? SUPERVISOR_TIMEOUT_WARNING_REMAINING_MS;
  if (warnBeforeMs <= 0) return () => void 0;
  const remaining = Math.min(timeoutMs, warnBeforeMs);
  const delay = Math.max(0, timeoutMs - remaining);
  let warningEmitted = false;
  let cancelled = false;
  const fire = () => {
    if (cancelled || warningEmitted) return;
    if (shutdown.isShuttingDown() || shutdown.hasTerminalEvent() || isChildExited()) {
      return;
    }
    warningEmitted = true;
    void (async () => {
      try {
        await appendEvent(
          channelName2,
          {
            kind: "supervisor_warning",
            by: `supervisor:${workerName2}`,
            worker: workerName2,
            reason: "approaching_timeout",
            timeout_ms: timeoutMs,
            remaining_ms: remaining
          },
          args.project
        );
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        log.write(`[supervisor] warning append failed: ${msg}
`);
      }
    })();
  };
  const timer = setTimeout(fire, delay);
  timer.unref?.();
  return () => {
    cancelled = true;
    clearTimeout(timer);
  };
}

// emma/runtime/channel/upstream/cli/supervisor.ts
var SHUTDOWN_GRACE_MS = 3e3;
async function finalizeSupervisorExit(args) {
  const timer = setTimeout(() => {
    try {
      args.onDrainTimeout?.();
    } catch {
    }
    try {
      args.abortStdoutDrain();
    } catch {
    }
  }, args.drainTimeoutMs);
  await args.stdoutDrained.catch(() => void 0);
  clearTimeout(timer);
  await args.finalizeOnExit().catch(() => void 0);
  await args.cleanup().catch(() => void 0);
  args.exit();
}
function resolveProviderPath(provider, cwd) {
  const fallback = { command: provider, prefixArgs: [] };
  if (process.platform !== "win32") return fallback;
  try {
    const cmdName = `${provider}.cmd`;
    const dirs = [
      ...cwd ? [import_node_path4.default.join(cwd, "node_modules", ".bin")] : [],
      ...(process.env.PATH ?? "").split(import_node_path4.default.delimiter)
    ].filter(Boolean);
    for (const dir of dirs) {
      const cmdFile = import_node_path4.default.join(dir, cmdName);
      if (!import_node_fs7.default.existsSync(cmdFile)) continue;
      const content = import_node_fs7.default.readFileSync(cmdFile, "utf8");
      const m = content.match(/"%dp0%\\([^"]+?\.exe)"/i);
      if (m) {
        const exePath = import_node_path4.default.join(dir, m[1]);
        if (import_node_path4.default.basename(exePath).toLowerCase() !== "node.exe" && import_node_fs7.default.existsSync(exePath)) {
          return { command: exePath, prefixArgs: [] };
        }
      }
      const js = content.match(/"%dp0%\\([^"]+?\.(?:js|cjs|mjs))"/i);
      if (js) {
        const jsPath = import_node_path4.default.join(dir, js[1]);
        if (import_node_fs7.default.existsSync(jsPath)) {
          return { command: process.execPath, prefixArgs: [jsPath] };
        }
      }
    }
  } catch {
  }
  return fallback;
}
async function runSupervisor(channelName2, workerName2, configPath2) {
  const config = readConfig(configPath2);
  const project = process.env.TRELLIS_CHANNEL_PROJECT;
  import_node_fs7.default.writeFileSync(
    workerFile(channelName2, workerName2, "pid", project),
    String(process.pid)
  );
  const adapter = getAdapter(config.provider);
  const adapterCtx = adapter.createCtx();
  const systemPromptFile = workerFile(
    channelName2,
    workerName2,
    "system-prompt.md",
    project
  );
  import_node_fs7.default.writeFileSync(systemPromptFile, config.systemPrompt);
  const view = {
    resume: config.resume,
    model: config.model,
    thinking: config.thinking,
    tools: config.tools,
    systemPrompt: config.systemPrompt,
    systemPromptFile,
    sessionDir: config.sessionDir,
    workerExtension: config.workerExtension,
    cwd: config.cwd
  };
  const args = adapter.buildArgs(view);
  const env = {
    ...process.env,
    ...config.env,
    TRELLIS_HOOKS: "0",
    TRELLIS_CHANNEL: channelName2,
    TRELLIS_CHANNEL_AS: workerName2,
    EMMA_CHANNEL_WORKER: "1",
    EMMA_CHANNEL_PROMPT_FILE: systemPromptFile
  };
  const logPath = workerFile(channelName2, workerName2, "log", project);
  const log = import_node_fs7.default.createWriteStream(logPath);
  const resolvedProvider = resolveProviderPath(adapter.provider, config.cwd);
  const resolvedProviderDisplay = [
    resolvedProvider.command,
    ...resolvedProvider.prefixArgs
  ].join(" ");
  log.write(
    `[supervisor] starting ${adapter.provider} (resolved: ${resolvedProviderDisplay}) ${args.join(" ")}
`
  );
  const child = (0, import_node_child_process.spawn)(
    resolvedProvider.command,
    [...resolvedProvider.prefixArgs, ...args],
    {
      cwd: config.cwd,
      env,
      stdio: ["pipe", "pipe", "pipe"]
    }
  );
  const shutdown = createShutdown({
    channelName: channelName2,
    workerName: workerName2,
    log,
    getChild: () => child,
    graceMs: SHUTDOWN_GRACE_MS,
    timeoutMs: config.timeoutMs,
    ...config.idleTimeoutMs !== void 0 ? { idleTimeoutMs: config.idleTimeoutMs } : {}
  });
  const stdoutDrain = createStdoutDrainControl();
  const idleTimerRef = {};
  const turnTracker = new TurnTracker({
    onIdleExit: () => idleTimerRef.current?.pause(),
    onIdleEnter: () => idleTimerRef.current?.reset()
  });
  const stdoutDrained = startStdoutPump({
    channelName: channelName2,
    workerName: workerName2,
    child,
    adapter,
    adapterCtx,
    log,
    shutdown,
    turnTracker,
    processLines: stdoutDrain.processLines,
    signal: stdoutDrain.signal
  });
  let spawnFailed = false;
  let settleSpawn = () => void 0;
  const spawnSettled = new Promise((resolve) => {
    settleSpawn = resolve;
  });
  child.stderr.on("data", (b) => log.write(b));
  child.once("spawn", () => {
    settleSpawn();
  });
  child.on("error", (err) => {
    if (spawnFailed) return;
    log.write(`[supervisor] worker error: ${err.message}
`);
    if (!child.pid) {
      spawnFailed = true;
      settleSpawn();
      stdoutDrain.discard();
      void (async () => {
        try {
          await appendEvent(
            channelName2,
            {
              kind: "error",
              by: `supervisor:${workerName2}`,
              message: `worker spawn failed: ${err.message}`,
              provider: config.provider
            },
            project
          );
        } catch {
        }
        await cleanup(channelName2, workerName2).catch(() => void 0);
        process.exit(1);
      })();
      return;
    }
    shutdown.claim("crash");
    void (async () => {
      try {
        await appendEvent(
          channelName2,
          {
            kind: "error",
            by: `supervisor:${workerName2}`,
            message: `worker process error: ${err.message}`,
            provider: config.provider
          },
          project
        );
      } catch {
      }
      await shutdown.request("SIGTERM", "crash");
    })();
  });
  child.on("exit", (code, sig) => {
    void finalizeSupervisorExit({
      stdoutDrained,
      drainTimeoutMs: SHUTDOWN_GRACE_MS,
      abortStdoutDrain: stdoutDrain.abortReading,
      onDrainTimeout: () => log.write(
        `[supervisor] stdout did not close within ${SHUTDOWN_GRACE_MS}ms; draining buffered lines and exiting
`
      ),
      finalizeOnExit: () => shutdown.finalizeOnExit(code, sig),
      cleanup: () => cleanup(channelName2, workerName2),
      exit: () => process.exit(0)
    });
  });
  process.on("SIGTERM", () => {
    void shutdown.request(
      "SIGTERM",
      readExternalShutdownReason(channelName2, workerName2, project)
    );
  });
  process.on("SIGINT", () => void shutdown.request("SIGINT", "explicit-kill"));
  process.on("SIGHUP", () => void shutdown.request("SIGHUP", "explicit-kill"));
  await spawnSettled;
  if (spawnFailed) {
    stdoutDrain.discard();
    return;
  }
  if (shutdown.isShuttingDown()) {
    stdoutDrain.discard();
    await shutdown.awaitFinalize();
    return;
  }
  try {
    import_node_fs7.default.writeFileSync(
      workerFile(channelName2, workerName2, "worker-pid", project),
      String(child.pid)
    );
    await appendEvent(
      channelName2,
      {
        kind: "spawned",
        by: config.spawnedBy ?? "main",
        as: workerName2,
        provider: config.provider,
        pid: child.pid,
        inboxPolicy: config.inboxPolicy ?? DEFAULT_INBOX_POLICY,
        ...config.agent ? { agent: config.agent } : {},
        ...config.contextFiles && config.contextFiles.length > 0 ? { files: config.contextFiles } : {},
        ...config.contextManifests && config.contextManifests.length > 0 ? { manifests: config.contextManifests } : {}
      },
      project
    );
  } catch (err) {
    stdoutDrain.discard();
    throw err;
  }
  idleTimerRef.current = scheduleSupervisorIdleTimer({
    idleTimeoutMs: config.idleTimeoutMs ?? 0,
    shutdown,
    isChildExited: () => child.exitCode !== null || child.signalCode !== null,
    log
  });
  process.on("exit", () => idleTimerRef.current?.cancel());
  stdoutDrain.allowProcessing();
  if (config.timeoutMs && config.timeoutMs > 0) {
    setTimeout(() => {
      log.write(
        `[supervisor] timeout ${config.timeoutMs}ms reached, killing worker
`
      );
      void shutdown.request("SIGTERM", "timeout");
    }, config.timeoutMs).unref();
    scheduleSupervisorTimeoutWarning({
      channelName: channelName2,
      workerName: workerName2,
      timeoutMs: config.timeoutMs,
      warnBeforeMs: config.warnBeforeMs,
      shutdown,
      isChildExited: () => child.exitCode !== null || child.signalCode !== null,
      log,
      project
    });
  }
  const abort = new AbortController();
  process.on("exit", () => abort.abort());
  void runInboxWatcher({
    channelName: channelName2,
    workerName: workerName2,
    adapter,
    ctx: adapterCtx,
    child,
    signal: abort.signal,
    inboxPolicy: config.inboxPolicy ?? DEFAULT_INBOX_POLICY,
    turnTracker
  });
  if (adapter.handshake) {
    try {
      await adapter.handshake({ child, ctx: adapterCtx, view });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      log.write(`[supervisor] adapter handshake failed: ${msg}
`);
      void (async () => {
        try {
          await appendEvent(
            channelName2,
            {
              kind: "error",
              by: `supervisor:${workerName2}`,
              message: `handshake failed: ${msg}`,
              provider: config.provider,
              detail: { source: "handshake" }
            },
            project
          );
        } catch {
        }
        await shutdown.request("SIGTERM", "crash");
      })();
    }
  }
}
async function cleanup(channelName2, workerName2) {
  for (const suffix of [
    "pid",
    "worker-pid",
    "spawnlock",
    "shutdown-reason",
    "reservation"
  ]) {
    try {
      import_node_fs7.default.unlinkSync(
        workerFile(
          channelName2,
          workerName2,
          suffix,
          process.env.TRELLIS_CHANNEL_PROJECT
        )
      );
    } catch {
    }
  }
}
function readExternalShutdownReason(channelName2, workerName2, project) {
  const file = workerFile(channelName2, workerName2, "shutdown-reason", project);
  try {
    const reason = import_node_fs7.default.readFileSync(file, "utf-8").trim();
    import_node_fs7.default.unlinkSync(file);
    if (reason === "idle-timeout") return "idle-timeout";
  } catch {
  }
  return "explicit-kill";
}
function readConfig(p) {
  return JSON.parse(import_node_fs7.default.readFileSync(p, "utf-8"));
}

// emma/runtime/channel/supervisor-entry.ts
var [channelName, workerName, configPath] = import_node_process.default.argv.slice(2);
if (!channelName || !workerName || !configPath) {
  import_node_process.default.stderr.write(
    "Usage: channel-supervisor <channel> <worker> <config-path>\n"
  );
  import_node_process.default.exit(2);
}
runSupervisor(channelName, workerName, configPath).catch((error) => {
  import_node_process.default.stderr.write(
    `[emma-channel-supervisor] ${error instanceof Error ? error.stack ?? error.message : String(error)}
`
  );
  import_node_process.default.exit(1);
});
