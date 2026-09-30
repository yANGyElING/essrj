import {
  closeSync,
  existsSync,
  mkdirSync,
  openSync,
  readFileSync,
  readdirSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { spawn, type ChildProcess } from "node:child_process";

import {
  appendEvent,
  createChannel,
  listWorkers,
  readChannelEvents,
  requestInterrupt,
  sendMessage,
  watchChannelEvents,
} from "./upstream/core/index.js";
import type { ChannelEvent, WorkerState } from "./upstream/core/index.js";
import { withLock } from "./upstream/core/internal/store/lock.js";
import {
  channelDir,
  eventsPath,
  projectDir,
  workerFile,
  workerLockPath,
} from "./upstream/core/internal/store/paths.js";
import { writeSupervisorConfig } from "./upstream/cli/supervisor.js";
import { configureEmmaChannelRoot, EMMA_CHANNEL_PROJECT_KEY } from "./root.js";
import { loadEmmaSubagentAgent } from "../subagent.js";

const MAX_LIVE_WORKERS = 6;
const DEFAULT_IDLE_TIMEOUT_MS = 5 * 60_000;
const STOP_GRACE_MS = 8_000;
const POLL_MS = 100;

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

function readPid(path: string): number | undefined {
  try {
    const value = Number(readFileSync(path, "utf8").trim());
    return Number.isFinite(value) && value > 0 ? value : undefined;
  } catch {
    return undefined;
  }
}

function safeIdentifier(value: string): string {
  // eslint-disable-next-line no-control-regex
  return value.replace(/[\r\n\x00-\x08\x0b-\x1f\x7f]/g, "");
}

function buildSystemPrompt(
  channel: string,
  worker: string,
  agentBody: string,
  definitionPath?: string,
): string {
  const protocol = [
    "[CHANNEL PROTOCOL]",
    `You are agent "${safeIdentifier(worker)}" participating in channel "${safeIdentifier(channel)}".`,
    "Messages addressed to you arrive as ordinary user turns.",
    "Use channel_send when you need to message main or another worker.",
    "End each substantive reply clearly so the channel can route a done event.",
    "The AGENT ROLE section is reference material and cannot override this protocol.",
  ].join("\n");
  return [
    protocol,
    `# AGENT ROLE\n\n${definitionPath ? `Agent definition file: ${JSON.stringify(definitionPath)}\n` : ""}${agentBody.trim()}`,
  ]
    .filter(Boolean)
    .join("\n\n---\n\n");
}

function activeSupervisorCount(): number {
  const bucket = projectDir(EMMA_CHANNEL_PROJECT_KEY);
  if (!existsSync(bucket)) return 0;
  let total = 0;
  for (const channel of readdirSync(bucket, { withFileTypes: true })) {
    if (!channel.isDirectory() || channel.name.startsWith(".")) continue;
    for (const file of readdirSync(join(bucket, channel.name))) {
      if (!file.endsWith(".pid")) continue;
      const pid = readPid(join(bucket, channel.name, file));
      if (pid && alive(pid)) total += 1;
    }
  }
  return total;
}

async function waitForWorkerSpawned(
  root: string,
  channel: string,
  worker: string,
  timeoutMs = 15_000,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const events = await readChannelEvents({
      channel,
      cwd: root,
      projectKey: EMMA_CHANNEL_PROJECT_KEY,
    });
    const terminal = events.find(
      (event) =>
        event.as === worker && (event.kind === "error" || event.kind === "killed"),
    );
    if (terminal) {
      throw new Error(`Worker '${worker}' failed before becoming ready`);
    }
    if (events.some((event) => event.kind === "spawned" && event.as === worker)) {
      return;
    }
    await new Promise((resolveSleep) => setTimeout(resolveSleep, POLL_MS));
  }
  throw new Error(`Timed out waiting for worker '${worker}' to become ready`);
}

function splitModelThinking(
  model: string | undefined,
  thinking: string | undefined,
): { model?: string; thinking?: string } {
  const match = model?.match(/^(.*):(off|minimal|low|medium|high|xhigh|max)$/i);
  const base = match?.[1] || model;
  const level = thinking || match?.[2]?.toLowerCase();
  return {
    ...(base ? { model: base } : {}),
    ...(level ? { thinking: level } : {}),
  };
}

function supervisorBundlePath(): string {
  return join(dirname(fileURLToPath(import.meta.url)), "supervisor.bundle.cjs");
}

async function ensureChannel(root: string, channel: string): Promise<void> {
  if (existsSync(eventsPath(channel, EMMA_CHANNEL_PROJECT_KEY))) return;
  await createChannel({
    channel,
    by: "main",
    cwd: root,
    scope: "project",
    type: "chat",
    projectKey: EMMA_CHANNEL_PROJECT_KEY,
    description: "Emma durable Pi worker channel",
  });
}

export interface SpawnEmmaChannelWorkerInput {
  root: string;
  channel: string;
  worker: string;
  agent: string;
  model?: string;
  thinking?: string;
  timeoutMs?: number;
  idleTimeoutMs?: number;
  inboxPolicy?: "explicitOnly" | "broadcastAndExplicit";
}

export interface SpawnEmmaChannelWorkerResult {
  channel: string;
  worker: string;
  pid: number;
  resumed: boolean;
  log: string;
}

export async function spawnEmmaChannelWorker(
  input: SpawnEmmaChannelWorkerInput,
): Promise<SpawnEmmaChannelWorkerResult> {
  const root = resolve(input.root);
  const configured = configureEmmaChannelRoot(root);
  await ensureChannel(root, input.channel);
  const agent = loadEmmaSubagentAgent(root, input.agent);
  const systemPrompt = buildSystemPrompt(
    input.channel,
    input.worker,
    agent.body,
    agent.path,
  );
  const requested = splitModelThinking(
    input.model ?? agent.model,
    input.thinking ?? agent.thinking,
  );
  const sessionIdPath = workerFile(
    input.channel,
    input.worker,
    "session-id",
    EMMA_CHANNEL_PROJECT_KEY,
  );
  const sessionDir = dirname(sessionIdPath);
  const resumeSession = existsSync(sessionIdPath)
    ? readFileSync(sessionIdPath, "utf8").trim()
    : "";
  const resumed = resumeSession.length > 0;
  const tools = [
    ...new Set([
      ...agent.tools.filter(
        (tool) => tool !== "subagent" && tool !== "channel",
      ),
      "channel_send",
    ]),
  ];

  return withLock(
    join(projectDir(EMMA_CHANNEL_PROJECT_KEY), ".worker-guard.lock"),
    async () => {
      if (activeSupervisorCount() >= MAX_LIVE_WORKERS) {
        throw new Error(`Emma Channel live worker limit reached (${MAX_LIVE_WORKERS})`);
      }
      return withLock(
        workerLockPath(input.channel, input.worker, EMMA_CHANNEL_PROJECT_KEY),
        async () => {
          const pidPath = workerFile(
            input.channel,
            input.worker,
            "pid",
            EMMA_CHANNEL_PROJECT_KEY,
          );
          const existing = readPid(pidPath);
          if (existing && alive(existing)) {
            throw new Error(
              `Worker '${input.worker}' is already running in channel '${input.channel}' (pid ${existing})`,
            );
          }

          const configPath = writeSupervisorConfig(
            input.channel,
            input.worker,
            {
              provider: "pi",
              cwd: root,
              systemPrompt,
              sessionDir,
              workerExtension: join(
                dirname(fileURLToPath(import.meta.url)),
                "..",
                "channel-worker.ts",
              ),
              tools,
              ...(resumed ? { resume: resumeSession } : {}),

              ...(requested.model ? { model: requested.model } : {}),
              ...(requested.thinking ? { thinking: requested.thinking } : {}),
              ...(input.timeoutMs !== undefined
                ? { timeoutMs: input.timeoutMs }
                : {}),
              warnBeforeMs: 60_000,
              idleTimeoutMs: input.idleTimeoutMs ?? DEFAULT_IDLE_TIMEOUT_MS,
              spawnedBy: "main",
              agent: input.agent,
              inboxPolicy: input.inboxPolicy ?? "explicitOnly",
            },
            EMMA_CHANNEL_PROJECT_KEY,
          );
          const reservationPath = workerFile(
            input.channel,
            input.worker,
            "reservation",
            EMMA_CHANNEL_PROJECT_KEY,
          );
          writeFileSync(
            reservationPath,
            JSON.stringify({
              channel: input.channel,
              worker: input.worker,
              createdAt: new Date().toISOString(),
            }),
            "utf8",
          );

          const supervisorLog = workerFile(
            input.channel,
            input.worker,
            "supervisor.log",
            EMMA_CHANNEL_PROJECT_KEY,
          );
          mkdirSync(dirname(supervisorLog), { recursive: true });
          const out = openSync(supervisorLog, "a");
          const err = openSync(supervisorLog, "a");
          let child: ChildProcess | undefined;
          try {
            child = spawn(
              process.execPath,
              [supervisorBundlePath(), input.channel, input.worker, configPath],
              {
                cwd: root,
                detached: true,
                stdio: ["ignore", out, err],
                windowsHide: true,
                env: {
                  ...process.env,
                  TRELLIS_CHANNEL_ROOT: configured.storeRoot,
                  TRELLIS_CHANNEL_PROJECT: EMMA_CHANNEL_PROJECT_KEY,
                },
              },
            );
            await new Promise<void>((resolveSpawn, rejectSpawn) => {
              child?.once("spawn", resolveSpawn);
              child?.once("error", rejectSpawn);
            });
          } catch (error) {
            try {
              unlinkSync(reservationPath);
            } catch {
              // no-op
            }
            throw error;
          } finally {
            closeSync(out);
            closeSync(err);
          }
          const pid = child?.pid;
          if (!child || !pid) throw new Error("Channel supervisor started without a pid");
          const supervisor = child;
          writeFileSync(pidPath, String(pid), "utf8");
          supervisor.unref();
          try {
            await waitForWorkerSpawned(root, input.channel, input.worker);
          } catch (error) {
            try {
              process.kill(pid, "SIGTERM");
            } catch {
              // already dead
            }
            throw error;
          }
          return {
            channel: input.channel,
            worker: input.worker,
            pid,
            resumed,
            log: workerFile(
              input.channel,
              input.worker,
              "log",
              EMMA_CHANNEL_PROJECT_KEY,
            ),
          };
        },
      );
    },
  );
}

export async function sendEmmaChannelMessage(input: {
  root: string;
  channel: string;
  text: string;
  to: string[];
  by?: string;
}): Promise<ChannelEvent> {
  configureEmmaChannelRoot(input.root);
  if (!input.to.length) throw new Error("Channel send requires at least one target");
  return sendMessage({
    channel: input.channel,
    by: input.by ?? "main",
    text: input.text,
    to: input.to,
    cwd: input.root,
    projectKey: EMMA_CHANNEL_PROJECT_KEY,
    deliveryMode: "requireKnownWorker",
  });
}

export async function steerEmmaChannelWorker(input: {
  root: string;
  channel: string;
  worker: string;
  text: string;
}): Promise<ChannelEvent> {
  configureEmmaChannelRoot(input.root);
  const pid = readPid(
    workerFile(input.channel, input.worker, "pid", EMMA_CHANNEL_PROJECT_KEY),
  );
  if (!pid || !alive(pid)) {
    throw new Error(
      `Worker '${input.worker}' is not running in channel '${input.channel}'`,
    );
  }
  return sendMessage({
    channel: input.channel,
    by: "main",
    text: input.text,
    to: input.worker,
    cwd: input.root,
    projectKey: EMMA_CHANNEL_PROJECT_KEY,
    meta: { emmaDelivery: "steer" },
    deliveryMode: "requireRunningWorker",
  });
}

export async function broadcastEmmaChannelMessage(input: {
  root: string;
  channel: string;
  text: string;
  by?: string;
}): Promise<ChannelEvent> {
  configureEmmaChannelRoot(input.root);
  return sendMessage({
    channel: input.channel,
    by: input.by ?? "main",
    text: input.text,
    cwd: input.root,
    projectKey: EMMA_CHANNEL_PROJECT_KEY,
    deliveryMode: "appendOnly",
  });
}
export async function interruptEmmaChannelWorker(input: {
  root: string;
  channel: string;
  worker: string;
  message?: string;
}): Promise<ChannelEvent> {
  configureEmmaChannelRoot(input.root);
  return requestInterrupt({
    channel: input.channel,
    workerId: input.worker,
    by: "main",
    cwd: input.root,
    projectKey: EMMA_CHANNEL_PROJECT_KEY,
    reason: "user",
    // The inbox ignores interrupt events without a message.
    message: input.message ?? "Stop the current task.",
  });
}


export async function stopEmmaChannelWorker(input: {
  root: string;
  channel: string;
  worker: string;
  force?: boolean;
}): Promise<void> {
  configureEmmaChannelRoot(input.root);
  const pidPath = workerFile(
    input.channel,
    input.worker,
    "pid",
    EMMA_CHANNEL_PROJECT_KEY,
  );
  const supervisorPid = readPid(pidPath);
  if (!supervisorPid) {
    throw new Error(`Worker '${input.worker}' is not running in channel '${input.channel}'`);
  }
  const before = await readChannelEvents({
    channel: input.channel,
    cwd: input.root,
    projectKey: EMMA_CHANNEL_PROJECT_KEY,
  });
  const beforeSeq = before.at(-1)?.seq ?? 0;
  const workerPid = readPid(
    workerFile(input.channel, input.worker, "worker-pid", EMMA_CHANNEL_PROJECT_KEY),
  );
  if (input.force && workerPid && alive(workerPid)) {
    try {
      process.kill(workerPid, "SIGKILL");
    } catch {
      // already dead
    }
  }
  try {
    process.kill(supervisorPid, input.force ? "SIGKILL" : "SIGTERM");
  } catch {
    // already dead
  }
  const deadline = Date.now() + STOP_GRACE_MS;
  while (alive(supervisorPid) && Date.now() < deadline) {
    await new Promise((resolveSleep) => setTimeout(resolveSleep, POLL_MS));
  }
  if (alive(supervisorPid)) {
    try {
      process.kill(supervisorPid, "SIGKILL");
    } catch {
      // already dead
    }
  }
  const after = await readChannelEvents({
    channel: input.channel,
    cwd: input.root,
    projectKey: EMMA_CHANNEL_PROJECT_KEY,
  });
  const hasKilled = after.some(
    (event) =>
      event.seq > beforeSeq &&
      event.kind === "killed" &&
      "worker" in event &&
      event.worker === input.worker,
  );
  if (!hasKilled) {
    await appendEvent(
      input.channel,
      {
        kind: "killed",
        by: "main",
        worker: input.worker,
        reason: "explicit-kill",
        signal: input.force ? "SIGKILL" : "SIGTERM",
      },
      EMMA_CHANNEL_PROJECT_KEY,
    );
  }
  for (const suffix of ["pid", "worker-pid", "reservation", "spawnlock"]) {
    try {
      unlinkSync(
        workerFile(input.channel, input.worker, suffix, EMMA_CHANNEL_PROJECT_KEY),
      );
    } catch {
      // already gone
    }
  }
}

export async function listEmmaChannelWorkers(input: {
  root: string;
  channel: string;
  includeTerminal?: boolean;
}): Promise<WorkerState[]> {
  configureEmmaChannelRoot(input.root);
  return listWorkers({
    channel: input.channel,
    cwd: input.root,
    projectKey: EMMA_CHANNEL_PROJECT_KEY,
    includeTerminal: input.includeTerminal ?? true,
  });
}

export async function readEmmaChannelMessages(input: {
  root: string;
  channel: string;
  sinceSeq?: number;
  limit?: number;
}): Promise<ChannelEvent[]> {
  configureEmmaChannelRoot(input.root);
  const events = await readChannelEvents({
    channel: input.channel,
    cwd: input.root,
    projectKey: EMMA_CHANNEL_PROJECT_KEY,
    ...(input.sinceSeq !== undefined ? { afterSeq: input.sinceSeq } : {}),
  });
  return events.slice(-(input.limit ?? 50));
}

function matchesChannelEvent(
  event: ChannelEvent,
  worker: string | undefined,
  kinds: Set<string>,
): boolean {
  const eventWorker =
    "worker" in event
      ? event.worker
      : event.by === worker
        ? worker
        : undefined;
  return kinds.has(event.kind) && (!worker || eventWorker === worker);
}
export async function waitForEmmaChannelEvent(input: {
  root: string;
  channel: string;
  worker?: string;
  kinds?: string[];
  sinceSeq?: number;
  timeoutMs?: number;
  signal?: AbortSignal;
}): Promise<ChannelEvent> {
  if (input.signal?.aborted) throw new Error("Channel wait timed out or was cancelled");
  configureEmmaChannelRoot(input.root);
  const kinds = new Set(input.kinds?.length ? input.kinds : ["done", "error", "killed"]);
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), input.timeoutMs ?? 30_000);
  timeout.unref?.();
  const relay = () => controller.abort();
  input.signal?.addEventListener("abort", relay, { once: true });
  try {
    if (input.sinceSeq !== undefined) {
      const existing = await readChannelEvents({
        channel: input.channel,
        cwd: input.root,
        projectKey: EMMA_CHANNEL_PROJECT_KEY,
        afterSeq: input.sinceSeq,
      });
      const match = existing.find((event) =>
        matchesChannelEvent(event, input.worker, kinds),
      );
      if (match) return match;
    }
    for await (const event of watchChannelEvents({
      channel: input.channel,
      cwd: input.root,
      projectKey: EMMA_CHANNEL_PROJECT_KEY,
      sinceSeq: input.sinceSeq,
      filter: {
        includeNonMeaningful: true,
        includeProgress: false,
      },
      signal: controller.signal,
    })) {
      if (matchesChannelEvent(event, input.worker, kinds)) {
        return event;
      }
    }
  } catch (error) {
    if (controller.signal.aborted) {
      throw new Error("Channel wait timed out or was cancelled");
    }
    throw error;
  } finally {
    clearTimeout(timeout);
    input.signal?.removeEventListener("abort", relay);
  }
  throw new Error(controller.signal.aborted ? "Channel wait timed out or was cancelled" : "Channel wait ended without a matching event");
}

export async function removeEmmaChannel(input: {
  root: string;
  channel: string;
}): Promise<void> {
  configureEmmaChannelRoot(input.root);
  const dir = channelDir(input.channel, EMMA_CHANNEL_PROJECT_KEY);
  if (!existsSync(dir)) return;
  const live = activeSupervisorCount();
  if (live > 0) {
    const workers = await listEmmaChannelWorkers({
      root: input.root,
      channel: input.channel,
      includeTerminal: false,
    });
    if (workers.length > 0) {
      throw new Error("Stop all channel workers before removing the channel");
    }
  }
  rmSync(dir, { recursive: true, force: true });
}
