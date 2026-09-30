import fs from "node:fs";
import path from "node:path";

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import { Check } from "typebox/value";

import { sendMessage } from "./channel/upstream/core/api/send.js";
import { assertSafeName } from "./channel/upstream/core/internal/store/paths.js";

const PROJECT_KEY = "_default";
const MAX_MESSAGE_LENGTH = 100_000;
const MAX_TARGETS = 6;
const PARAMETERS = Type.Object({
  message: Type.String({ minLength: 1, maxLength: MAX_MESSAGE_LENGTH }),
  to: Type.Union([
    Type.String({ minLength: 1 }),
    Type.Array(Type.String({ minLength: 1 }), { minItems: 1, maxItems: MAX_TARGETS }),
  ]),
}, { additionalProperties: false });

function isInside(root: string, candidate: string): boolean {
  const rel = path.relative(root, candidate);
  return rel === "" || (!rel.startsWith(`..${path.sep}`) && rel !== ".." && !path.isAbsolute(rel));
}

function requiredEnv(name: string): string {
  const value = process.env[name]?.trim();
  if (!value) throw new Error(`Missing ${name} for Emma Channel worker`);
  return value;
}

function workerPrompt(): string {
  const root = fs.realpathSync(requiredEnv("TRELLIS_CHANNEL_ROOT"));
  const file = fs.realpathSync(requiredEnv("EMMA_CHANNEL_PROMPT_FILE"));
  if (!isInside(root, file)) {
    throw new Error("Emma Channel prompt file escapes the channel store");
  }
  return fs.readFileSync(file, "utf8");
}

function normalizedTargets(value: unknown): string[] {
  const raw = Array.isArray(value) ? value : typeof value === "string" ? [value] : [];
  const targets = [...new Set(raw.map((item) => String(item).trim()).filter(Boolean))];
  if (targets.length > MAX_TARGETS) {
    throw new Error(`channel_send supports at most ${MAX_TARGETS} targets`);
  }
  for (const target of targets) {
    if (target !== "main") assertSafeName(target, "worker");
  }
  return targets;
}

export default function channelWorkerExtension(pi: ExtensionAPI): void {
  if (process.env.EMMA_CHANNEL_WORKER !== "1") return;

  const channel = requiredEnv("TRELLIS_CHANNEL");
  const worker = requiredEnv("TRELLIS_CHANNEL_AS");
  assertSafeName(channel, "channel");
  assertSafeName(worker, "worker");
  // The detached supervisor owns these values. The child tool never derives a
  // project bucket from its cwd, which could point at another checkout.
  process.env.TRELLIS_CHANNEL_PROJECT = PROJECT_KEY;
  const role = workerPrompt();

  pi.on("before_agent_start", async (event) => ({
    systemPrompt: `${event.systemPrompt}\n\n${role}`,
  }));

  pi.registerTool({
    name: "channel_send",
    label: "Channel Send",
    description: "Send a durable message to main or named workers; returns stored message seqs.",
    parameters: PARAMETERS,
    async execute(_toolCallId, input) {
      try {
        if (!Check(PARAMETERS, input)) throw new Error("Invalid channel_send arguments");
        const message = String(input.message ?? "").trim();
        if (!message) throw new Error("channel_send requires a non-empty message");
        const targets = normalizedTargets(input.to);
        if (targets.length === 0) throw new Error("channel_send requires to");

        const seqs: number[] = [];
        const main = targets.filter((target) => target === "main");
        const workers = targets.filter((target) => target !== "main");
        if (main.length > 0) {
          const event = await sendMessage({
            channel,
            projectKey: PROJECT_KEY,
            by: worker,
            text: message,
            to: "main",
            deliveryMode: "appendOnly",
          });
          seqs.push(event.seq);
        }
        if (workers.length > 0) {
          const event = await sendMessage({
            channel,
            projectKey: PROJECT_KEY,
            by: worker,
            text: message,
            to: workers.length === 1 ? workers[0] : workers,
            deliveryMode: "requireKnownWorker",
          });
          seqs.push(event.seq);
        }

        return {
          content: [
            {
              type: "text" as const,
              text: `Channel message persisted at seq ${seqs.join(", ")}.`,
            },
          ],
          details: {
            kind: "emma-channel-send-result",
            channel,
            by: worker,
            seqs,
          },
        };
      } catch (error) {
        return {
          content: [
            {
              type: "text" as const,
              text: error instanceof Error ? error.message : String(error),
            },
          ],
          details: {
            kind: "emma-channel-send-result",
            channel,
            by: worker,
            seqs: [],
          },
          isError: true,
        };
      }
    },
  });
}
