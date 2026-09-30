import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import { Check } from "typebox/value";
import { getAgentDir } from "@earendil-works/pi-coding-agent";
import { join } from "node:path";
import {
  interruptEmmaChannelWorker,
  listEmmaChannelWorkers,
  readEmmaChannelMessages,
  sendEmmaChannelMessage,
  spawnEmmaChannelWorker,
  steerEmmaChannelWorker,
  stopEmmaChannelWorker,
  waitForEmmaChannelEvent,
} from "./channel/control.js";

const MAX_TEXT = 100_000;
const MAX_TARGETS = 6;
const NAME = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const ACTION_FIELDS = {
  spawn: ["worker", "agent", "text"],
  send: ["to", "text"],
  steer: ["worker", "text"],
  list: [],
  messages: ["sinceSeq", "limit"],
  wait: ["worker", "sinceSeq", "timeoutMs"],
  interrupt: ["worker", "text"],
  stop: ["worker"],
} as const;
const PARAMETERS = Type.Unsafe({
  type: "object",
  additionalProperties: false,
  required: ["action", "channel"],
  properties: {
    action: { type: "string", enum: Object.keys(ACTION_FIELDS) },
    channel: { type: "string", minLength: 1, maxLength: 128 },
    worker: { type: ["string", "null"], minLength: 1, maxLength: 128, description: "spawn defaults to agent; required steer/interrupt/stop; optional wait filter." },
    agent: { type: ["string", "null"], minLength: 1, maxLength: 128, description: `spawn: role name without .md; .pi/agents/ before ${join(getAgentDir(), "agents").replace(/\\/g, "/")}/.` },
    text: { type: ["string", "null"], minLength: 1, maxLength: MAX_TEXT, description: "Required send/steer; optional spawn/interrupt." },
    to: { type: ["string", "array", "null"], minLength: 1, maxLength: 128, items: { type: "string", minLength: 1, maxLength: 128 }, minItems: 1, maxItems: MAX_TARGETS, description: "Required send target(s)." },
    sinceSeq: { type: ["integer", "null"], minimum: 0, description: "messages/wait: after seq; null wait starts now." },
    limit: { type: ["integer", "null"], minimum: 1, maximum: 1000, description: "messages; default 50." },
    timeoutMs: { type: ["integer", "null"], minimum: 1, maximum: 86_400_000, description: "wait milliseconds; default 30000; timeout only ends waiting." },
  },
});

type ChannelInput = {
  action: keyof typeof ACTION_FIELDS;
  channel: string;
  worker?: string;
  agent?: string;
  text?: string;
  to?: string | string[];
  sinceSeq?: number;
  limit?: number;
  timeoutMs?: number;
};
type ChannelContext = { cwd?: string };
type ChannelPi = Pick<ExtensionAPI, "registerTool">;

function text(value: unknown, label: string): string {
  if (typeof value !== "string" || !value.trim() || value.length > MAX_TEXT)
    throw new Error(`Invalid ${label}`);
  return value.trim();
}

function name(value: unknown, label: string): string {
  const result = text(value, label);
  if (!NAME.test(result)) throw new Error(`Invalid ${label}: use lowercase-kebab-case`);
  return result;
}

function parseInput(input: unknown): ChannelInput {
  if (!Check(PARAMETERS, input)) throw new Error("Invalid channel arguments");
  const args = Object.fromEntries(Object.entries(input as Record<string, unknown>).filter(([, value]) => value != null)) as ChannelInput;
  const allowed = new Set<string>(["action", "channel", ...ACTION_FIELDS[args.action]]);
  for (const key of Object.keys(args)) {
    if (!allowed.has(key)) throw new Error(`channel ${args.action} does not use ${key}`);
  }
  args.channel = name(args.channel, "channel");
  if (args.worker !== undefined) args.worker = name(args.worker, "worker");
  if (args.agent !== undefined) args.agent = name(args.agent, "agent");
  if (args.to !== undefined)
    args.to = (Array.isArray(args.to) ? args.to : [args.to]).map((target) => name(target, "target"));
  return args;
}

function output(value: unknown) {
  return { content: [{ type: "text" as const, text: JSON.stringify(value) }], details: { kind: "emma-channel-result", value } };
}

export function registerEmmaChannelTool(pi: ChannelPi): void {
  pi.registerTool({
    name: "channel",
    label: "Channel",
    description: "Persistent workers. spawn starts/resumes; send queues a turn; steer redirects after the current tool; list states; messages reads events; wait awaits terminal events; interrupt aborts; stop closes. IDs: lowercase-kebab-case. Unused: null.",
    parameters: PARAMETERS,
    async execute(_id: string, input: unknown, signal: AbortSignal | undefined, _update: unknown, context: ChannelContext) {
      const args = parseInput(input);
      const root = context.cwd ?? process.cwd();
      const channel = args.channel;
      switch (args.action) {
        case "spawn": {
          const agent = name(args.agent, "agent");
          const worker = name(args.worker ?? agent, "worker");
          const message = args.text === undefined ? undefined : text(args.text, "text");
          const spawned = await spawnEmmaChannelWorker({ root, channel, worker, agent });
          const sent = message === undefined ? undefined : await sendEmmaChannelMessage({ root, channel, text: message, to: [worker] });
          return output({ spawned, ...(sent ? { sent: { seq: sent.seq } } : {}) });
        }
        case "send": {
          const to = typeof args.to === "string" ? [args.to] : args.to;
          if (!to?.length) throw new Error("channel send requires to");
          return output(await sendEmmaChannelMessage({ root, channel, text: text(args.text, "text"), to: [...new Set(to)] }));
        }
        case "steer":
          return output(await steerEmmaChannelWorker({ root, channel, worker: name(args.worker, "worker"), text: text(args.text, "text") }));
        case "list":
          return output(await listEmmaChannelWorkers({ root, channel }));
        case "messages":
          return output(await readEmmaChannelMessages({ root, channel, sinceSeq: args.sinceSeq, limit: args.limit }));
        case "wait":
          return output(await waitForEmmaChannelEvent({ root, channel, worker: args.worker, sinceSeq: args.sinceSeq, timeoutMs: args.timeoutMs, signal }));
        case "interrupt":
          return output(await interruptEmmaChannelWorker({ root, channel, worker: name(args.worker, "worker"), ...(args.text === undefined ? {} : { message: text(args.text, "text") }) }));
        case "stop":
          await stopEmmaChannelWorker({ root, channel, worker: name(args.worker, "worker") });
          return output({ ok: true, channel, worker: args.worker });
      }
    },
  });
}
