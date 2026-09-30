import type {
  ParseResult,
  SupervisorView,
  WorkerAdapter,
  WorkerChild,
} from "./types.js";

interface PendingResponse {
  command: string;
  nonTerminalReject: boolean;
  resolve: (value: Record<string, unknown>) => void;
  reject: (error: Error) => void;
}

interface AcceptedWaiter {
  resolve: (id: string) => void;
  reject: (error: Error) => void;
  promise: Promise<string>;
}

export interface PiRpcCtx {
  nextId: number;
  pending: Map<string, PendingResponse>;
  accepted: Map<string, AcceptedWaiter>;
  ready: boolean;
  activePromptId?: string;
  finalText: string;
  usage?: Record<string, unknown>;
  model?: string;
  sessionFile?: string;
  sessionId?: string;
}

const MAX_PROGRESS_TEXT = 8192;

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function stringValue(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

function bounded(value: unknown): string | undefined {
  if (typeof value !== "string" || value.length === 0) return undefined;
  return value.length <= MAX_PROGRESS_TEXT
    ? value
    : `${value.slice(0, MAX_PROGRESS_TEXT)}\n[truncated]`;
}

function parseLine(line: string): Record<string, unknown> | undefined {
  try {
    const parsed = JSON.parse(line.trim());
    return isRecord(parsed) ? parsed : undefined;
  } catch {
    return undefined;
  }
}

function textFromContent(content: unknown): string {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content
    .filter(isRecord)
    .filter((part) => part.type === "text" && typeof part.text === "string")
    .map((part) => String(part.text))
    .join("\n")
    .trim();
}

function nextRequest(
  ctx: PiRpcCtx,
  command: string,
  payload: Record<string, unknown> = {},
  nonTerminalReject = false,
): { id: string; line: string; response: Promise<Record<string, unknown>> } {
  const id = `emma-channel-${++ctx.nextId}`;
  let resolve!: (value: Record<string, unknown>) => void;
  let reject!: (error: Error) => void;
  const response = new Promise<Record<string, unknown>>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  ctx.pending.set(id, { command, nonTerminalReject, resolve, reject });
  return {
    id,
    line: `${JSON.stringify({ id, type: command, ...payload })}\n`,
    response,
  };
}

function acceptedWaiter(): AcceptedWaiter {
  let resolve!: (id: string) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<string>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { resolve, reject, promise };
}

function withTimeout<T>(promise: Promise<T>, timeoutMs: number, message: string): Promise<T> {
  return new Promise<T>((resolve, reject) => {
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
      },
    );
  });
}

function promptRequest(
  ctx: PiRpcCtx,
  message: string,
  options: { streamingBehavior?: "steer"; nonTerminalReject?: boolean } = {},
): string {
  const req = nextRequest(
    ctx,
    "prompt",
    {
      message,
      ...(options.streamingBehavior
        ? { streamingBehavior: options.streamingBehavior }
        : {}),
    },
    options.nonTerminalReject === true,
  );
  ctx.activePromptId = req.id;
  ctx.accepted.set(req.id, acceptedWaiter());
  // The response is consumed through the accepted waiter. Suppress an
  // unhandled rejection if Pi rejects the command before acceptance.
  void req.response.catch(() => undefined);
  return req.line;
}

function responseResult(
  event: Record<string, unknown>,
  ctx: PiRpcCtx,
): ParseResult {
  const id = stringValue(event.id);
  if (!id) return { events: [] };
  const pending = ctx.pending.get(id);
  if (!pending) return { events: [] };
  ctx.pending.delete(id);

  if (event.success !== true) {
    const message =
      stringValue(event.error) ??
      stringValue(isRecord(event.data) ? event.data.error : undefined) ??
      `${pending.command} rejected by Pi RPC`;
    const error = new Error(message);
    pending.reject(error);
    const accepted = ctx.accepted.get(id);
    accepted?.reject(error);
    ctx.accepted.delete(id);
    if (ctx.activePromptId === id) ctx.activePromptId = undefined;
    if (pending.nonTerminalReject) {
      return {
        events: [
          {
            kind: "progress",
            payload: {
              provider: "pi",
              detail: { phase: "rejected", requestId: id, message },
            },
          },
        ],
      };
    }
    return {
      events: [
        {
          kind: "error",
          payload: {
            message,
            provider: "pi",
            detail: { phase: "rejected", requestId: id },
          },
        },
      ],
    };
  }

  pending.resolve(event);
  if (pending.command === "get_state") {
    const data = isRecord(event.data) ? event.data : {};
    ctx.sessionFile = stringValue(data.sessionFile);
    ctx.sessionId = stringValue(data.sessionId);
    ctx.model = stringValue(isRecord(data.model) ? data.model.id : undefined);
    ctx.ready = true;
    return {
      events: [],
      ...(ctx.sessionFile
        ? { side: { persistSessionId: ctx.sessionFile } }
        : {}),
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
            detail: { phase: "accepted", requestId: id },
          },
        },
      ],
    };
  }

  return { events: [] };
}

export function createPiRpcCtx(): PiRpcCtx {
  return {
    nextId: 0,
    pending: new Map(),
    accepted: new Map(),
    ready: false,
    finalText: "",
  };
}

export function buildPiRpcArgs(view: SupervisorView): string[] {
  const args = [
    "--mode",
    "rpc",
    "--extension",
    view.workerExtension,
    "--session-dir",
    view.sessionDir,
    "--name",
    "emma-channel-worker",
  ];
  if (view.resume) args.push("--session", view.resume);
  if (view.model) args.push("--model", view.model);
  if (view.thinking) args.push("--thinking", view.thinking);
  args.push("--tools", [...new Set([...view.tools, "channel_send"])].join(","));
  return args;
}

export function parsePiRpcLine(line: string, ctx: PiRpcCtx): ParseResult {
  const event = parseLine(line);
  if (!event) return { events: [] };
  const type = stringValue(event.type);
  if (type === "response") return responseResult(event, ctx);

  if (type === "agent_start") {
    return {
      events: [{ kind: "progress", payload: { detail: { phase: "running" } } }],
    };
  }

  if (type === "message_update") {
    const update = isRecord(event.assistantMessageEvent)
      ? event.assistantMessageEvent
      : {};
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
              ...(delta ? { delta } : {}),
            },
          },
        },
      ],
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
              ...(stringValue(event.toolCallId)
                ? { toolCallId: stringValue(event.toolCallId) }
                : {}),
              ...(type === "tool_execution_end"
                ? { isError: event.isError === true }
                : {}),
            },
          },
        },
      ],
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
    ctx.activePromptId = undefined;
    return {
      events: [
        {
          kind: "done",
          payload: {
            text: ctx.finalText,
            provider: "pi",
            ...(ctx.model ? { model: ctx.model } : {}),
            ...(ctx.usage ? { usage: ctx.usage } : {}),
            detail: {
              phase: "settled",
              ...(requestId ? { requestId } : {}),
            },
          },
        },
      ],
    };
  }

  return { events: [] };
}

export const piAdapter: WorkerAdapter<PiRpcCtx> = {
  provider: "pi",
  buildArgs: buildPiRpcArgs,
  createCtx: createPiRpcCtx,
  async handshake({ child, ctx }) {
    const req = nextRequest(ctx, "get_state");
    child.stdin.write(req.line);
    await withTimeout(
      req.response,
      30_000,
      "Pi RPC get_state timed out",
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
    ctx.usage = undefined;
    const marked = delivery
      ? `<!-- emma-channel-delivery:${delivery.inputSeq} -->\n${text}`
      : text;
    return promptRequest(ctx, marked);
  },
  encodeSteerMessage(text, ctx, delivery) {
    if (!delivery.active) {
      ctx.finalText = "";
      ctx.usage = undefined;
    }
    const marked = `<!-- emma-channel-steer:${delivery.inputSeq} -->\n${text}`;
    return promptRequest(ctx, marked, {
      ...(delivery.active ? { streamingBehavior: "steer" as const } : {}),
      nonTerminalReject: true,
    });
  },
  encodeInterruptMessage(text, ctx) {
    const abort = nextRequest(ctx, "abort");
    void abort.response.catch(() => undefined);
    return `${abort.line}${promptRequest(ctx, text)}`;
  },
  async waitForAccepted(ctx, timeoutMs = 30_000) {
    const id = ctx.activePromptId;
    if (!id) throw new Error("No active Pi RPC prompt awaiting acceptance");
    const waiter = ctx.accepted.get(id);
    if (!waiter) return id;
    return withTimeout(
      waiter.promise,
      timeoutMs,
      "Pi RPC prompt acceptance timed out",
    );
  },
};
