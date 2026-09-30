export const EMMA_CHILD_PUBLISH_EVENT = "emma:child-observer:v1:publish";
export const EMMA_CHILD_SNAPSHOT_REQUEST_EVENT = "emma:child-observer:v1:snapshot";
export const EMMA_CHILD_SNAPSHOT_REPLY_PREFIX = "emma:child-observer:v1:snapshot:";
export const EMMA_CHILD_CHANGED_EVENT = "emma:child-observer:v1:changed";

export const MAX_OBSERVED_CHILDREN = 16;
export const MAX_CHILD_WORK_EVENTS = 64;
export const MAX_PUBLIC_TEXT_BYTES = 2 * 1024;

const MAX_INPUT_TEXT_BYTES = MAX_PUBLIC_TEXT_BYTES * 8;
const MAX_INPUT_TEXT_CODE_UNITS = MAX_INPUT_TEXT_BYTES;
const MAX_SESSION_ID_LENGTH = 256;
const MAX_REQUEST_ID_LENGTH = 128;
const CHILD_KEY_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/;
const REQUEST_ID_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/;
const LIFECYCLES = new Set(["pending", "running", "completed", "failed", "stopped"]);
const TERMINAL_LIFECYCLES = new Set(["completed", "failed", "stopped"]);

type EventBus = {
  emit(channel: string, data: unknown): void;
  on?: (channel: string, handler: (data: unknown) => void) => (() => void) | void;
};

export type EmmaChildLifecycle = "pending" | "running" | "completed" | "failed" | "stopped";

export type EmmaChildWork =
  | { type: "assistant"; ts: number; text: string }
  | { type: "tool_start"; ts: number; tool: string; argsSummary?: string }
  | { type: "tool_end"; ts: number; tool: string; isError: boolean }
  | { type: "stdout"; ts: number; text: string }
  | { type: "stderr"; ts: number; text: string };

export type EmmaChildStateUpdate = {
  type: "state";
  name: string;
  lifecycle: EmmaChildLifecycle;
  startedAt: number;
  updatedAt: number;
  model?: string;
  thinking?: string;
  requestedModel?: string;
  requestedThinking?: string;
  lastUsedModel?: string;
  lastUsedThinking?: string;
  controlStatus?: string;
  controlRevision?: number;
};

export type EmmaChildPublish = {
  version: 1;
  sessionId: string;
  childKey: string;
  update: EmmaChildStateUpdate | EmmaChildWork;
};

export type EmmaChildSnapshotRequest = {
  version: 1;
  requestId: string;
  sessionId: string;
};

export type EmmaObservedChild = {
  key: string;
  name: string;
  lifecycle: EmmaChildLifecycle;
  startedAt: number;
  updatedAt: number;
  model?: string;
  thinking?: string;
  requestedModel?: string;
  requestedThinking?: string;
  lastUsedModel?: string;
  lastUsedThinking?: string;
  controlStatus?: string;
  controlRevision?: number;
  work: EmmaChildWork[];
};

export type EmmaChildSnapshot = {
  version: 1;
  sessionId: string;
  revision: number;
  children: EmmaObservedChild[];
};

export type EmmaChildSnapshotReply = EmmaChildSnapshot & { requestId: string };
export type EmmaChildChanged = { version: 1; sessionId: string; revision: number };

function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : undefined;
}

function hasOnlyKeys(value: Record<string, unknown>, keys: readonly string[]): boolean {
  const allowed = new Set(keys);
  return Object.keys(value).every((key) => allowed.has(key));
}

function safeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function boundedUtf8(value: string, maxBytes: number): string {
  const bytes = Buffer.from(value, "utf8");
  if (bytes.length <= maxBytes) return value;
  let end = maxBytes;
  while (end > 0 && (bytes[end]! & 0xc0) === 0x80) end -= 1;
  return bytes.subarray(0, end).toString("utf8");
}

function publicText(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const limited = value.length > MAX_INPUT_TEXT_CODE_UNITS
    ? value.slice(0, MAX_INPUT_TEXT_CODE_UNITS)
    : value;
  if (!limited.trim()) return undefined;
  const input = boundedUtf8(limited, MAX_INPUT_TEXT_BYTES);
  const clean = input
    .replace(/\x1b\][\s\S]*?(?:\x07|\x1b\\|$)|\x9d[\s\S]*?(?:\x07|\x9c|$)/g, "")
    .replace(/\x1b[PX^_][\s\S]*?(?:\x1b\\|$)|[\x90\x98\x9e\x9f][\s\S]*?(?:\x9c|$)/g, "")
    .replace(/\x1b\[[0-?]*[ -/]*[@-~]?|\x9b[0-?]*[ -/]*[@-~]?/g, "")
    .replace(/\x1b[ -/]*[@-~]?|[\x80-\x9f]/g, "")
    .replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/g, "");
  const bounded = boundedUtf8(clean, MAX_PUBLIC_TEXT_BYTES);
  return bounded.trim() ? bounded : undefined;
}

function validSessionId(value: unknown): value is string {
  return typeof value === "string"
    && value.length > 0
    && value.length <= MAX_SESSION_ID_LENGTH
    && !/[\x00-\x1f\x7f-\x9f]/.test(value);
}

function validChildKey(value: unknown): value is string {
  return typeof value === "string" && CHILD_KEY_PATTERN.test(value);
}

function validRequestId(value: unknown): value is string {
  return typeof value === "string"
    && value.length <= MAX_REQUEST_ID_LENGTH
    && REQUEST_ID_PATTERN.test(value);
}

function parseWork(value: unknown): EmmaChildWork | undefined {
  const raw = record(value);
  if (!raw || typeof raw.type !== "string" || !safeInteger(raw.ts)) return undefined;
  if (raw.type === "assistant" || raw.type === "stdout" || raw.type === "stderr") {
    if (!hasOnlyKeys(raw, ["type", "ts", "text"])) return undefined;
    const text = publicText(raw.text);
    return text ? { type: raw.type, ts: raw.ts, text } : undefined;
  }
  if (raw.type === "tool_start") {
    if (!hasOnlyKeys(raw, ["type", "ts", "tool", "argsSummary"])) return undefined;
    const tool = publicText(raw.tool);
    const argsSummary = raw.argsSummary === undefined ? undefined : publicText(raw.argsSummary);
    if (!tool || (raw.argsSummary !== undefined && !argsSummary)) return undefined;
    return { type: "tool_start", ts: raw.ts, tool, ...(argsSummary ? { argsSummary } : {}) };
  }
  if (raw.type === "tool_end") {
    if (!hasOnlyKeys(raw, ["type", "ts", "tool", "isError"]) || typeof raw.isError !== "boolean")
      return undefined;
    const tool = publicText(raw.tool);
    return tool ? { type: "tool_end", ts: raw.ts, tool, isError: raw.isError } : undefined;
  }
  return undefined;
}

function cloneChild(child: EmmaObservedChild): EmmaObservedChild {
  return { ...child, work: child.work.map((item) => ({ ...item })) };
}

export function createEmmaChildObserver(events: EventBus): {
  startSession(sessionId: string): void;
  clear(): void;
  dispose(): void;
} {
  let sessionId = "";
  let revision = 0;
  const children = new Map<string, EmmaObservedChild>();

  const snapshot = (requestedSessionId: string): EmmaChildSnapshot => ({
    version: 1,
    sessionId: requestedSessionId,
    revision: requestedSessionId === sessionId ? revision : 0,
    children: requestedSessionId === sessionId
      ? [...children.values()].map(cloneChild)
      : [],
  });

  const changed = () => {
    revision += 1;
    try {
      events.emit(EMMA_CHILD_CHANGED_EVENT, { version: 1, sessionId, revision });
    } catch {
      // Observation must never affect the child producer.
    }
  };

  const publish = (value: unknown) => {
    const envelope = record(value);
    if (!envelope || !hasOnlyKeys(envelope, ["version", "sessionId", "childKey", "update"])) return;
    if (!sessionId || envelope.version !== 1 || envelope.sessionId !== sessionId || !validChildKey(envelope.childKey)) return;
    const update = record(envelope.update);
    if (!update || typeof update.type !== "string") return;

    const existing = children.get(envelope.childKey);
    if (update.type === "state") {
      if (!hasOnlyKeys(update, ["type", "name", "lifecycle", "startedAt", "updatedAt", "model", "thinking", "requestedModel", "requestedThinking", "lastUsedModel", "lastUsedThinking", "controlStatus", "controlRevision"])) return;
      const optionalTextFields = ["model", "thinking", "requestedModel", "requestedThinking", "lastUsedModel", "lastUsedThinking", "controlStatus"];
      for (const field of optionalTextFields) {
        if (update[field] !== undefined && !publicText(update[field])) return;
      }
      if (update.controlRevision !== undefined && !safeInteger(update.controlRevision)) return;
      const name = publicText(update.name);
      if (!name || !LIFECYCLES.has(update.lifecycle as string)
        || !safeInteger(update.startedAt) || !safeInteger(update.updatedAt)
        || update.updatedAt < update.startedAt) return;
      const lifecycle = update.lifecycle as EmmaChildLifecycle;
      if (!existing) {
        if (children.size >= MAX_OBSERVED_CHILDREN) return;
        children.set(envelope.childKey, {
          key: envelope.childKey,
          name,
          lifecycle,
          startedAt: update.startedAt,
          updatedAt: update.updatedAt,
          ...(update.model ? { model: update.model as string } : {}),
          ...(update.thinking ? { thinking: update.thinking as string } : {}),
          ...(update.requestedModel ? { requestedModel: update.requestedModel as string } : {}),
          ...(update.requestedThinking ? { requestedThinking: update.requestedThinking as string } : {}),
          ...(update.lastUsedModel ? { lastUsedModel: update.lastUsedModel as string } : {}),
          ...(update.lastUsedThinking ? { lastUsedThinking: update.lastUsedThinking as string } : {}),
          ...(update.controlStatus ? { controlStatus: update.controlStatus as string } : {}),
          ...(update.controlRevision !== undefined ? { controlRevision: update.controlRevision as number } : {}),
          work: [],

        });
        changed();
        return;
      }
      if (existing.startedAt !== update.startedAt || update.updatedAt < existing.updatedAt) return;
      if (TERMINAL_LIFECYCLES.has(existing.lifecycle) && lifecycle !== existing.lifecycle) return;
      if (existing.name === name && existing.lifecycle === lifecycle && existing.updatedAt === update.updatedAt) return;
      existing.name = name;
      existing.lifecycle = lifecycle;
      existing.updatedAt = update.updatedAt;
      for (const field of ["model", "thinking", "requestedModel", "requestedThinking", "lastUsedModel", "lastUsedThinking", "controlStatus"] as const) {
        if (update[field] !== undefined) existing[field] = update[field] as string;
      }
      if (update.controlRevision !== undefined) existing.controlRevision = update.controlRevision as number;
      changed();
      return;
    }

    if (!existing) return;
    const work = parseWork(update);
    if (!work) return;
    existing.work.push(work);
    if (existing.work.length > MAX_CHILD_WORK_EVENTS)
      existing.work.splice(0, existing.work.length - MAX_CHILD_WORK_EVENTS);
    existing.updatedAt = Math.max(existing.updatedAt, work.ts);
    changed();
  };

  const requestSnapshot = (value: unknown) => {
    const request = record(value);
    if (!request || !hasOnlyKeys(request, ["version", "requestId", "sessionId"])) return;
    if (request.version !== 1 || !validRequestId(request.requestId) || !validSessionId(request.sessionId)) return;
    try {
      events.emit(
        `${EMMA_CHILD_SNAPSHOT_REPLY_PREFIX}${request.requestId}`,
        { requestId: request.requestId, ...snapshot(request.sessionId) },
      );
    } catch {
      // A broken observer must not affect Emma or child execution.
    }
  };

  const disposers = [
    events.on?.(EMMA_CHILD_PUBLISH_EVENT, publish),
    events.on?.(EMMA_CHILD_SNAPSHOT_REQUEST_EVENT, requestSnapshot),
  ].filter((dispose): dispose is () => void => typeof dispose === "function");

  return {
    startSession(nextSessionId) {
      sessionId = validSessionId(nextSessionId) ? nextSessionId : "";
      revision = 0;
      children.clear();
    },
    clear() {
      sessionId = "";
      revision = 0;
      children.clear();
    },
    dispose() {
      for (const dispose of disposers) dispose();
      sessionId = "";
      revision = 0;
      children.clear();
    },
  };
}
