import { randomUUID } from "node:crypto";
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  renameSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, parse, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

export const SUBAGENT_CONTROL_VERSION = 1;
export const SUBAGENT_DEFAULTS_ENV = "EMMA_SUBAGENT_DEFAULTS_FILE";
export const SUBAGENT_CONTROL_DIR_ENV = "EMMA_SUBAGENT_CONTROL_DIR";
export const SUBAGENT_CONTROL_FILE_ENV = "EMMA_SUBAGENT_CONTROL_FILE";
export const SUBAGENT_ACK_FILE_ENV = "EMMA_SUBAGENT_ACK_FILE";
export const SUBAGENT_CHILD_KEY_ENV = "EMMA_SUBAGENT_CHILD_KEY";
export const SUBAGENT_CONTROL_EXTENSION_ENV = "EMMA_SUBAGENT_CONTROL_EXTENSION";
export const SUBAGENT_INITIAL_CONFIG_ENV = "EMMA_SUBAGENT_INITIAL_CONFIG";
export const SUBAGENT_READY_FILE_ENV = "EMMA_SUBAGENT_READY_FILE";

export const THINKING_LEVELS = ["off", "minimal", "low", "medium", "high", "xhigh", "max"] as const;
export type ThinkingLevel = (typeof THINKING_LEVELS)[number];
export type ControlScope = "project" | "global";

const CHILD_KEY_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/;
const ROLE_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;
const MODEL_PATTERN = /^[^\u0000\r\n]{1,512}$/;
const MAX_FILE_BYTES = 256 * 1024;
const MAX_ROLES = 128;
const MAX_HEADERS = 32;
const MAX_HEADER_LENGTH = 512;

export type ProviderRoute = {
  provider: string;
  model: string;
  baseUrl?: string;
  api?: string;
  apiKey?: string;
  headers?: Record<string, string>;
  authHeader?: boolean;
};

export type RoleOverride = {
  scope: ControlScope;
  name: string;
  model?: string;
  thinking?: ThinkingLevel;
  provider?: ProviderRoute;
};

export type DefaultsFile = {
  version: 1;
  roles: RoleOverride[];
};

export type ControlCommand = {
  version: 1;
  childKey: string;
  revision: number;
  model?: string;
  thinking?: ThinkingLevel;
  provider?: ProviderRoute;
};

export type ControlStatus =
  | "accepted"
  | "applied"
  | "rejected"
  | "stale"
  | "unavailable";

export type ControlAck = {
  version: 1;
  childKey: string;
  revision: number;
  status: ControlStatus;
  requested?: { model?: string; thinking?: ThinkingLevel; provider?: string };
  selected?: { model?: string; thinking?: string; provider?: string };
  lastUsed?: { model?: string; thinking?: string; provider?: string };
  errorCode?: string;
  errorMessage?: string;
};

export type ChildControlPaths = {
  childKey: string;
  controlDir: string;
  commandFile: string;
  ackFile: string;
  readyFile: string;
};

export function validChildKey(value: unknown): value is string {
  return typeof value === "string" && CHILD_KEY_PATTERN.test(value);
}

export function validRoleName(value: unknown): value is string {
  return typeof value === "string" && ROLE_PATTERN.test(value);
}

export function validThinking(value: unknown): value is ThinkingLevel {
  return typeof value === "string" && (THINKING_LEVELS as readonly string[]).includes(value.toLowerCase())
    && value === value.toLowerCase();
}

function boundedString(value: unknown, max: number): string | undefined {
  if (typeof value !== "string" || !value.trim() || value.length > max) return undefined;
  return value.trim();
}

function plainObject(value: unknown): Record<string, unknown> | undefined {
  return value && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : undefined;
}

function onlyKeys(value: Record<string, unknown>, keys: readonly string[]): boolean {
  const allowed = new Set(keys);
  return Object.keys(value).every((key) => allowed.has(key));
}

function safeRevision(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0;
}

function validModel(value: unknown): value is string {
  return typeof value === "string" && MODEL_PATTERN.test(value.trim()) && Boolean(value.trim());
}

function parseProvider(value: unknown): ProviderRoute | undefined {
  const raw = plainObject(value);
  if (!raw || !onlyKeys(raw, ["provider", "model", "baseUrl", "api", "apiKey", "headers", "authHeader"])) return undefined;
  if (!boundedString(raw.provider, 128) || !validModel(raw.model)) return undefined;
  if (raw.baseUrl !== undefined && !boundedString(raw.baseUrl, 2048)) return undefined;
  if (raw.api !== undefined && !boundedString(raw.api, 128)) return undefined;
  if (raw.apiKey !== undefined && (typeof raw.apiKey !== "string" || raw.apiKey.length > 4096 || /[\u0000\r\n]/.test(raw.apiKey))) return undefined;
  if (raw.authHeader !== undefined && typeof raw.authHeader !== "boolean") return undefined;
  let headers: Record<string, string> | undefined;
  if (raw.headers !== undefined) {
    const headerObject = plainObject(raw.headers);
    if (!headerObject || Object.keys(headerObject).length > MAX_HEADERS) return undefined;
    headers = {};
    for (const [key, header] of Object.entries(headerObject)) {
      if (!/^[A-Za-z0-9-]{1,128}$/.test(key) || typeof header !== "string" || header.length > MAX_HEADER_LENGTH || /[\u0000\r\n]/.test(header)) return undefined;
      headers[key] = header;
    }
  }
  return {
    provider: raw.provider as string,
    model: (raw.model as string).trim(),
    ...(raw.baseUrl ? { baseUrl: (raw.baseUrl as string).trim() } : {}),
    ...(raw.api ? { api: (raw.api as string).trim() } : {}),
    ...(raw.apiKey !== undefined ? { apiKey: raw.apiKey as string } : {}),
    ...(headers ? { headers } : {}),
    ...(raw.authHeader !== undefined ? { authHeader: raw.authHeader as boolean } : {}),
  };
}

function parseRole(value: unknown): RoleOverride | undefined {
  const raw = plainObject(value);
  if (!raw || !onlyKeys(raw, ["scope", "name", "model", "thinking", "provider"])) return undefined;
  if ((raw.scope !== "project" && raw.scope !== "global") || !validRoleName(raw.name)) return undefined;
  if (raw.model !== undefined && !validModel(raw.model)) return undefined;
  if (raw.thinking !== undefined && !validThinking(raw.thinking)) return undefined;
  if (raw.provider !== undefined && !parseProvider(raw.provider)) return undefined;
  return {
    scope: raw.scope,
    name: raw.name as string,
    ...(raw.model ? { model: (raw.model as string).trim() } : {}),
    ...(raw.thinking ? { thinking: raw.thinking as ThinkingLevel } : {}),
    ...(raw.provider ? { provider: parseProvider(raw.provider) } : {}),
  };
}

export function parseDefaults(value: unknown): DefaultsFile | undefined {
  const raw = plainObject(value);
  if (!raw || !onlyKeys(raw, ["version", "roles"]) || raw.version !== 1 || !Array.isArray(raw.roles) || raw.roles.length > MAX_ROLES) return undefined;
  const roles = raw.roles.map(parseRole);
  return roles.every((role): role is RoleOverride => Boolean(role)) ? { version: 1, roles } : undefined;
}

export function parseCommand(value: unknown, expectedChildKey?: string): ControlCommand | undefined {
  const raw = plainObject(value);
  if (!raw || !onlyKeys(raw, ["version", "childKey", "revision", "model", "thinking", "provider"]) || raw.version !== 1) return undefined;
  if (!validChildKey(raw.childKey) || (expectedChildKey !== undefined && raw.childKey !== expectedChildKey) || !safeRevision(raw.revision)) return undefined;
  if (raw.model !== undefined && !validModel(raw.model)) return undefined;
  if (raw.thinking !== undefined && !validThinking(raw.thinking)) return undefined;
  if (raw.provider !== undefined && !parseProvider(raw.provider)) return undefined;
  if (raw.model === undefined && raw.thinking === undefined && raw.provider === undefined) return undefined;
  return {
    version: 1,
    childKey: raw.childKey,
    revision: raw.revision,
    ...(raw.model ? { model: (raw.model as string).trim() } : {}),
    ...(raw.thinking ? { thinking: raw.thinking as ThinkingLevel } : {}),
    ...(raw.provider ? { provider: parseProvider(raw.provider) } : {}),
  };
}

function ensureNoSymlinkPath(target: string): void {
  const absolute = resolve(target);
  const root = parse(absolute).root;
  let current = root;
  for (const part of absolute.slice(root.length).split(/[\\/]+/).filter(Boolean)) {
    current = join(current, part);
    try {
      if (lstatSync(current).isSymbolicLink()) throw new Error("control path contains a symbolic link");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  }
}
function safeReadJson(file: string): unknown {
  try {
    ensureNoSymlinkPath(dirname(file));
    const stat = lstatSync(file);
    if (!stat.isFile() || stat.isSymbolicLink() || stat.size > MAX_FILE_BYTES) return undefined;
    return JSON.parse(readFileSync(file, "utf8"));
  } catch {
    return undefined;
  }
}

function readCommandFile(file: string): { present: boolean; value?: unknown } {
  try {
    ensureNoSymlinkPath(dirname(file));
    const stat = lstatSync(file);
    if (!stat.isFile() || stat.isSymbolicLink() || stat.size > MAX_FILE_BYTES) return { present: true };
    return { present: true, value: JSON.parse(readFileSync(file, "utf8")) };
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ENOENT"
      ? { present: false }
      : { present: true };
  }
}

export function parseAck(value: unknown, expectedChildKey?: string): ControlAck | undefined {
  const raw = plainObject(value);
  if (!raw || !onlyKeys(raw, ["version", "childKey", "revision", "status", "requested", "selected", "lastUsed", "errorCode", "errorMessage"]) || raw.version !== 1) return undefined;
  const revisionValid = safeRevision(raw.revision)
    || (raw.revision === 0 && raw.status === "rejected");
  if (!validChildKey(raw.childKey) || (expectedChildKey !== undefined && raw.childKey !== expectedChildKey) || !revisionValid) return undefined;
  if (!["accepted", "applied", "rejected", "stale", "unavailable"].includes(String(raw.status))) return undefined;
  for (const field of ["requested", "selected", "lastUsed"]) {
    if (raw[field] !== undefined && !plainObject(raw[field])) return undefined;
  }
  if (raw.errorCode !== undefined && typeof raw.errorCode !== "string") return undefined;
  if (raw.errorMessage !== undefined && typeof raw.errorMessage !== "string") return undefined;
  return raw as unknown as ControlAck;
}

export function readControlAck(file: string | undefined, expectedChildKey?: string): ControlAck | undefined {
  if (!file) return undefined;
  return parseAck(safeReadJson(resolve(file)), expectedChildKey);
}

export function readRoleOverride(file: string | undefined, scope: ControlScope, name: string): RoleOverride | undefined {
  if (!file || !validRoleName(name)) return undefined;
  const parsed = parseDefaults(safeReadJson(resolve(file)));
  return parsed?.roles.find((role) => role.scope === scope && role.name === name);
}

export function createChildControl(controlDir: string | undefined, childKey = randomUUID().replace(/-/g, "")): ChildControlPaths | undefined {
  if (!controlDir || !validChildKey(childKey)) return undefined;
  const root = resolve(controlDir);
  const commandFile = join(root, `${childKey}.command.json`);
  const ackFile = join(root, `${childKey}.ack.json`);
  const readyFile = join(root, `${childKey}.ready.json`);
  try {
    ensureNoSymlinkPath(root);
    mkdirSync(root, { recursive: true, mode: 0o700 });
    ensureNoSymlinkPath(root);
    if (process.platform !== "win32") chmodSync(root, 0o700);
    return { childKey, controlDir: root, commandFile, ackFile, readyFile };
  } catch {
    return undefined;
  }
}

export function secureWriteJson(file: string, value: unknown): void {
  const target = resolve(file);
  ensureNoSymlinkPath(dirname(target));
  if (existsSync(target) && lstatSync(target).isSymbolicLink()) throw new Error("control file is a symbolic link");
  mkdirSync(dirname(target), { recursive: true, mode: 0o700 });
  ensureNoSymlinkPath(dirname(target));
  const temporary = `${target}.${process.pid}.${randomUUID()}.tmp`;
  writeFileSync(temporary, `${JSON.stringify(value)}\n`, { flag: "wx", mode: 0o600 });
  if (process.platform !== "win32") chmodSync(temporary, 0o600);
  renameSync(temporary, target);
}

export function writeControlAck(file: string, ack: ControlAck): void {
  secureWriteJson(file, ack);
}

export function writeChildReady(file: string, childKey: string): void {
  secureWriteJson(file, { version: 1, childKey, ready: true });
}

export function removeChildControl(paths: ChildControlPaths | undefined): void {
  if (!paths) return;
  for (const file of [paths.commandFile, paths.ackFile, paths.readyFile]) {
    try { unlinkSync(file); } catch {}
  }
}

export function safeErrorCode(value: unknown): string {
  return typeof value === "string" && /^[A-Z0-9_]{1,48}$/.test(value) ? value : "CONTROL_ERROR";
}

export function safeErrorMessage(_value: unknown): string {
  // Provider implementations may include URLs, headers, or request bodies in errors.
  return "control request rejected";
}

function modelId(route: ProviderRoute | undefined, model: string | undefined): string | undefined {
  return model ?? route?.model;
}

function selectedModelLabel(model: { provider?: string; id?: string } | undefined) {
  if (!model?.id) return undefined;
  return { model: model.id, ...(model.provider ? { provider: model.provider } : {}) };
}

function providerConfig(route: ProviderRoute) {
  return {
    ...(route.baseUrl ? { baseUrl: route.baseUrl } : {}),
    ...(route.api ? { api: route.api } : {}),
    ...(route.apiKey !== undefined ? { apiKey: route.apiKey } : {}),
    ...(route.headers ? { headers: route.headers } : {}),
    ...(route.authHeader !== undefined ? { authHeader: route.authHeader } : {}),
    models: [{
      id: route.model.includes("/") ? route.model.slice(route.model.lastIndexOf("/") + 1) : route.model,
      name: route.model,
      reasoning: true,
      input: ["text"],
      contextWindow: 200000,
      maxTokens: 16384,
    }],
  };
}

function findModel(context: any, route: ProviderRoute | undefined, model: string | undefined) {
  const id = modelId(route, model);
  if (!id) return undefined;
  const registry = context?.modelRegistry;
  const available = typeof registry?.getAvailable === "function" ? registry.getAvailable() : [];
  const provider = route?.provider ?? (id.includes("/") ? id.slice(0, id.indexOf("/")) : undefined);
  const bareId = provider && id.startsWith(`${provider}/`) ? id.slice(provider.length + 1) : id;
  return available.find((candidate: any) => candidate?.id === id && (!provider || candidate.provider === provider))
    ?? available.find((candidate: any) => candidate?.id === bareId && (!provider || candidate.provider === provider));
}

export function subagentControlExtension(pi: ExtensionAPI | any): void {
  const commandFile = process.env[SUBAGENT_CONTROL_FILE_ENV];
  const ackFile = process.env[SUBAGENT_ACK_FILE_ENV];
  const readyFile = process.env[SUBAGENT_READY_FILE_ENV];
  const childKey = process.env[SUBAGENT_CHILD_KEY_ENV];
  if (!commandFile || !ackFile || !validChildKey(childKey)) return;

  let lastRevision = 0;
  let current: any;
  let selected: { model?: string; thinking?: string; provider?: string } | undefined;
  let requested: ControlCommand | undefined;
  let activeRevision: number | undefined;
  let malformedReported = false;
  let timer: ReturnType<typeof setInterval> | undefined;
  let stopped = false;

  const ack = (revision: number, status: ControlStatus, errorCode?: string, errorMessage?: string, ackRequested: ControlCommand | undefined = requested) => {
    try {
      writeControlAck(ackFile, {
        version: 1,
        childKey,
        revision,
        status,
        ...(ackRequested ? { requested: { model: ackRequested.model, thinking: ackRequested.thinking, provider: ackRequested.provider?.provider } } : {}),
        ...(selected ? { selected } : {}),
        ...(errorCode ? { errorCode: safeErrorCode(errorCode) } : {}),
        ...(errorMessage ? { errorMessage: safeErrorMessage(errorMessage) } : {}),
      });
    } catch {}
  };

  const applyTarget = async (command: ControlCommand, context: any, writeStatus: boolean): Promise<boolean> => {
    try {
      if (command.provider) pi.registerProvider(command.provider.provider, providerConfig(command.provider));
      const model = findModel(context, command.provider, command.model);
      if (command.model || command.provider) {
        if (!model) throw new Error("model unavailable");
        const ok = await pi.setModel(model);
        if (!ok) throw new Error("model API key unavailable");
        selected = selectedModelLabel(model);
      }
      if (command.thinking !== undefined) {
        pi.setThinkingLevel(command.thinking);
        selected = { ...(selected ?? {}), thinking: pi.getThinkingLevel?.() ?? command.thinking };
      }
      if (writeStatus) ack(command.revision, "accepted");
      return true;
    } catch (error) {
      if (writeStatus) ack(command.revision, "unavailable", "MODEL_UNAVAILABLE", "provider or model unavailable");
      return false;
    }
  };

  const apply = async (context: any) => {
    if (stopped || !context) return;
    const input = readCommandFile(commandFile);
    if (!input.present) return;
    if (input.value === undefined) {
      if (!malformedReported) {
        malformedReported = true;
        ack(0, "rejected", "INVALID_COMMAND", undefined, undefined);
      }
      return;
    }
    const raw = input.value;
    const command = parseCommand(raw, childKey);
    if (!command) {
      const candidate = plainObject(raw);
      const candidateKey = candidate?.childKey;
      const candidateRevision = candidate?.revision;
      if (candidateKey !== childKey || !safeRevision(candidateRevision)) return;
      if (candidateRevision <= lastRevision) {
        if (candidateRevision < lastRevision)
          ack(candidateRevision, "stale", "STALE_REVISION", undefined, undefined);
        return;
      }
      lastRevision = candidateRevision;
      ack(candidateRevision, "rejected", "INVALID_COMMAND", undefined, undefined);
      return;
    }
    malformedReported = false;
    if (command.revision <= lastRevision) {
      if (command.revision < lastRevision) ack(command.revision, "stale", "STALE_REVISION", undefined, undefined);
      return;
    }
    requested = command;
    lastRevision = command.revision;
    await applyTarget(command, context, true);
  };

  const start = async (_event: unknown, context: unknown) => {
    current = context;
    let initialReady = true;
    try {
      const initialValue = process.env[SUBAGENT_INITIAL_CONFIG_ENV];
      if (initialValue) {
        const initial = JSON.parse(initialValue);
        const command = parseCommand({ version: 1, childKey, revision: 1, ...initial }, childKey);
        if (command) initialReady = await applyTarget(command, context, false);
      }
    } catch {
      initialReady = false;
    }
    if (readyFile && initialReady) {
      try { writeChildReady(readyFile, childKey); } catch {}
    }
    void apply(context);
    if (!timer) {
      timer = setInterval(() => void apply(current), 250);
      timer.unref?.();
    }
  };
  const onMessageStart = (event: any) => {
    const message = event?.message;
    if (!requested || message?.role !== "assistant") return;
    activeRevision = requested.revision;
  };
  const onMessageEnd = (event: any) => {
    const message = event?.message;
    if (!requested || activeRevision !== requested.revision || message?.role !== "assistant" || typeof message.model !== "string") return;
    const target = requested.model ?? requested.provider?.model;
    const actual = message.model;
    const matchesModel = !target || actual === target || actual.endsWith(`/${target.split("/").at(-1)}`);
    if (!matchesModel) return;
    const provider = actual.includes("/") ? actual.slice(0, actual.indexOf("/")) : undefined;
    const thinking = selected?.thinking;
    selected = { model: actual, ...(provider ? { provider } : {}), ...(thinking ? { thinking } : {}) };
    ack(requested.revision, "applied");
    activeRevision = undefined;
  };
  const stop = () => {
    stopped = true;
    if (timer) clearInterval(timer);
    timer = undefined;
  };
  pi.on?.("session_start", start);
  pi.on?.("message_start", onMessageStart);
  pi.on?.("message_end", onMessageEnd);
  pi.on?.("session_shutdown", stop);
  if (current) start(undefined, current);
}

export default subagentControlExtension;

export function controlExtensionPath(): string {
  return fileURLToPath(new URL("./subagent-control.ts", import.meta.url));
}
