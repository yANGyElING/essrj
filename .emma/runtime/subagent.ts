/**
 * Direct port of the Pi subagent runtime from Trellis v0.6.16.
 *
 * Upstream: D:/Personal/vibe-coding/Trellis-main
 * Commit: 88f4834449da9b4f607ec05e322408a0aa66f2ce
 * Source: packages/cli/src/templates/pi/extensions/trellis/index.ts.txt
 *
 * Trellis-owned runtime logic stays in source order: CLI resolution, model and
 * thinking selection, bounded buffers, JSON event handling, subprocess
 * lifecycle, single/parallel/chain orchestration, cancellation, progress
 * state, and native rendering. Blocks marked EMMA ADAPTER are the only
 * project-specific substitutions.
 */
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, lstatSync, readdirSync, readFileSync, realpathSync, statSync } from "node:fs";
import { createRequire } from "node:module";
import { delimiter, dirname, isAbsolute, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { getAgentDir } from "@earendil-works/pi-coding-agent";
import { EMMA_CHILD_PUBLISH_EVENT } from "./child-observer.js";
import {
  createChildControl,
  controlExtensionPath,
  readControlAck,
  readRoleOverride,
  removeChildControl,
  SUBAGENT_ACK_FILE_ENV,
  SUBAGENT_CHILD_KEY_ENV,
  SUBAGENT_CONTROL_DIR_ENV,
  SUBAGENT_CONTROL_EXTENSION_ENV,
  SUBAGENT_CONTROL_FILE_ENV,
  SUBAGENT_DEFAULTS_ENV,
  SUBAGENT_INITIAL_CONFIG_ENV,
  SUBAGENT_READY_FILE_ENV,
  type ChildControlPaths,
  type ProviderRoute,
  type RoleOverride,
} from "./subagent-control.js";

const require = createRequire(import.meta.url);

type JsonObject = Record<string, unknown>;
type TextContent = { type: "text"; text: string };
type RunMode = "single" | "parallel" | "chain";
type RunStatus = "pending" | "running" | "succeeded" | "failed" | "cancelled";
type ToolStatus = "running" | "succeeded" | "failed";

interface ChildEventBus {
  emit(channel: string, data: unknown): void;
}

interface PiToolResult {
  content: TextContent[];
  details?: unknown;
  isError?: boolean;
}
interface PiExtensionContext {
  cwd?: string;
  sessionManager?: { getSessionId?: () => string };
  ui?: {
    notify?: (msg: string, type?: "info" | "warning" | "error") => void;
  };
}

export interface SubagentInput {
  agent?: string;
  prompt?: string | null;
  mode?: RunMode | null;
  prompts?: string[] | null;
  model?: string | null;
  thinking?: string | null;
}

interface AgentDefinition {
  name: string;
  body: string;
  path?: string;
  model?: string;
  thinking?: string;
  tools: string[];
  description?: string;
  declaredName?: string;
}

interface PiRunConfig {
  model?: string;
  thinking?: string;
  tools: string[];
  provider?: ProviderRoute;
}

interface Usage {
  input: number;
  output: number;
  cacheRead: number;
  cacheWrite: number;
  cost: number;
  ctxTokens: number;
  turns: number;
}

interface ToolTrace {
  id: string;
  name: string;
  args: string;
  status: ToolStatus;
  startedAt: number;
  finishedAt?: number;
}

interface RunState {
  id: string;
  agent: string;
  prompt: string;
  step?: number;
  status: RunStatus;
  startedAt?: number;
  finishedAt?: number;
  finalText: string;
  textTail: string;
  thinkingTail: string;
  stderrTail: string;
  tools: ToolTrace[];
  usage: Usage;
  model?: string;
  thinking?: string;
  requestedModel?: string;
  requestedThinking?: string;
  lastUsedModel?: string;
  lastUsedThinking?: string;
  controlStatus?: string;
  controlRevision?: number;
  controlActiveRevision?: number;
  controlTargetModel?: string;
  childKey?: string;
  errorMessage?: string;
  stopReason?: string;
}

export interface ProgressDetails {
  kind: "emma-subagent-progress";
  agent: string;
  mode: RunMode;
  startedAt: number;
  updatedAt: number;
  final: boolean;
  runs: RunState[];
}

export interface SubagentResult {
  output: string;
  details: ProgressDetails;
  failed: boolean;
}

export interface RunEmmaSubagentOptions {
  root: string;
  input: SubagentInput;
  signal?: AbortSignal;
  onUpdate?: (result: PiToolResult) => void;
  inheritedThinking?: string;
  inheritedModel?: string;
  agentDefinition?: string;
  defaultsFile?: string;
  roleScope?: "project" | "global";
  events?: ChildEventBus;
  sessionId?: string;
}

interface NativeCardHandle {
  state: JsonObject;
  invalidate: () => void;
  updatedAt: number;
}

const MAX_STDOUT = 8 * 1024 * 1024;
const MAX_STDERR = 1024 * 1024;
const MAX_TAIL = 256 * 1024;
const MAX_LINE_BUFFER = 1024 * 1024;
const MAX_TOOL_ARG_CHARS = 2048;
const MAX_TOOLS = 256;
const MAX_PARALLEL_PROMPTS = 6;
const ABORT_KILL_GRACE_MS = 1500;
// PI 0.84 COMPATIBILITY PATCH: ambient extensions can keep a settled print-mode child alive.
const SETTLED_EXIT_GRACE_MS = 1000;
const SETTLED_HARD_KILL_MS = 3000;
const THROTTLE_MS = 500;
const MAX_NATIVE_CARDS = 20;
const THINKING_LEVELS = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
const PI_CLI_SEGMENTS = [
  ["node_modules", "@earendil-works", "pi-coding-agent", "dist", "cli.js"],
  ["node_modules", "@mariozechner", "pi-coding-agent", "dist", "cli.js"],
];

let piTuiModule: {
  truncateToWidth?: (text: string, width: number, ellipsis?: string) => string;
} | null = null;
const nativeCards = new Map<string, NativeCardHandle>();
let activeSubagentToolCallId: string | null = null;

function piTui() {
  if (!piTuiModule) {
    try {
      piTuiModule = require("@earendil-works/pi-tui");
    } catch {
      piTuiModule = {};
    }
  }
  return piTuiModule;
}

function trunc(text: string, width: number) {
  const tui = piTui();
  if (tui && tui.truncateToWidth) {
    return tui.truncateToWidth(text, width, "…");
  }
  return text.length <= width
    ? text
    : width > 1
      ? `${text.slice(0, width - 1)}…`
      : text.slice(0, width);
}

function rememberNativeCard(id: string, card: NativeCardHandle) {
  nativeCards.set(id, card);
  const active = activeSubagentToolCallId
    ? nativeCards.get(activeSubagentToolCallId)
    : undefined;
  if (!active || card.updatedAt >= active.updatedAt) activeSubagentToolCallId = id;
  for (const key of nativeCards.keys()) {
    if (nativeCards.size <= MAX_NATIVE_CARDS) break;
    if (key !== activeSubagentToolCallId) nativeCards.delete(key);
  }
}

function isObj(value: unknown): value is JsonObject {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function isOptionalFiniteNumber(value: unknown): value is number | undefined {
  return value === undefined || isFiniteNumber(value);
}

function isOptionalString(value: unknown): value is string | undefined {
  return value === undefined || typeof value === "string";
}

function isUsage(value: unknown): value is Usage {
  if (!isObj(value)) return false;
  return [
    value.input,
    value.output,
    value.cacheRead,
    value.cacheWrite,
    value.cost,
    value.ctxTokens,
    value.turns,
  ].every((entry) => isFiniteNumber(entry) && entry >= 0);
}

function isToolTrace(value: unknown): value is ToolTrace {
  if (!isObj(value)) return false;
  return (
    typeof value.id === "string" &&
    typeof value.name === "string" &&
    typeof value.args === "string" &&
    (value.status === "running" || value.status === "succeeded" || value.status === "failed") &&
    isFiniteNumber(value.startedAt) &&
    isOptionalFiniteNumber(value.finishedAt)
  );
}

function isRunState(value: unknown): value is RunState {
  if (!isObj(value) || !Array.isArray(value.tools) || value.tools.length > MAX_TOOLS) return false;
  return (
    typeof value.id === "string" &&
    typeof value.agent === "string" &&
    typeof value.prompt === "string" &&
    (value.step === undefined || (Number.isInteger(value.step) && (value.step as number) > 0)) &&
    (value.status === "pending" ||
      value.status === "running" ||
      value.status === "succeeded" ||
      value.status === "failed" ||
      value.status === "cancelled") &&
    isOptionalFiniteNumber(value.startedAt) &&
    isOptionalFiniteNumber(value.finishedAt) &&
    typeof value.finalText === "string" &&
    typeof value.textTail === "string" &&
    typeof value.thinkingTail === "string" &&
    typeof value.stderrTail === "string" &&
    value.tools.every(isToolTrace) &&
    isUsage(value.usage) &&
    isOptionalString(value.model) &&
    isOptionalString(value.thinking) &&
    isOptionalString(value.requestedModel) &&
    isOptionalString(value.requestedThinking) &&
    isOptionalString(value.lastUsedModel) &&
    isOptionalString(value.lastUsedThinking) &&
    isOptionalString(value.controlStatus) &&
    isOptionalFiniteNumber(value.controlRevision) &&
    isOptionalFiniteNumber(value.controlActiveRevision) &&
    isOptionalString(value.controlTargetModel) &&
    isOptionalString(value.childKey) &&
    isOptionalString(value.errorMessage) &&
    isOptionalString(value.stopReason)
  );
}

function isProgressDetails(value: unknown): value is ProgressDetails {
  if (!isObj(value) || !Array.isArray(value.runs) || value.runs.length > MAX_PARALLEL_PROMPTS)
    return false;
  return (
    value.kind === "emma-subagent-progress" &&
    typeof value.agent === "string" &&
    (value.mode === "single" || value.mode === "parallel" || value.mode === "chain") &&
    isFiniteNumber(value.startedAt) &&
    isFiniteNumber(value.updatedAt) &&
    typeof value.final === "boolean" &&
    value.runs.every(isRunState)
  );
}

function textResult(textValue: unknown, details?: unknown, isError = false): PiToolResult {
  const result: PiToolResult = {
    content: [{ type: "text", text: typeof textValue === "string" ? textValue : String(textValue ?? "") }],
  };
  if (isProgressDetails(details)) result.details = details;
  if (isError) result.isError = true;
  return result;
}

function resultText(result: unknown): string {
  if (!isObj(result) || !Array.isArray(result.content)) return "(no output)";
  const block = result.content.find(
    (entry) => isObj(entry) && entry.type === "text" && typeof entry.text === "string",
  );
  return isObj(block) && typeof block.text === "string" ? block.text : "(no output)";
}

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function numberValue(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

function hash(value: string) {
  return createHash("sha256").update(value).digest("hex").slice(0, 24);
}

function readText(path: string) {
  try {
    return readFileSync(path, "utf8");
  } catch {
    return "";
  }
}

function isFile(path: string) {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

function oneLine(value: unknown, max = 80) {
  return String(value || "...").replace(/\s+/g, " ").trim().slice(0, max);
}

function formatDuration(ms: number) {
  if (ms < 1000) return `${ms}ms`;
  const seconds = Math.floor(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  return `${Math.floor(seconds / 60)}m${seconds % 60}s`;
}

function formatNumber(value: number) {
  if (!value) return "0";
  if (Math.abs(value) < 1000) return `${value}`;
  if (Math.abs(value) < 1_000_000) return `${(value / 1000).toFixed(1)}k`;
  return `${(value / 1_000_000).toFixed(1)}m`;
}

function formatUsage(usage: Usage, model?: string) {
  const parts: string[] = [];
  if (usage.turns) parts.push(`${usage.turns}t`);
  if (usage.input) parts.push(`↑${formatNumber(usage.input)}`);
  if (usage.output) parts.push(`↓${formatNumber(usage.output)}`);
  if (usage.cost) parts.push(`$${usage.cost.toFixed(3)}`);
  if (usage.ctxTokens) parts.push(`ctx:${formatNumber(usage.ctxTokens)}`);
  if (model) parts.push(model);
  return parts.join(" ");
}

function appendTail(current: string, next: string, max: number) {
  if (!next) return current;
  const combined = current + next;
  return combined.length <= max ? combined : combined.slice(-max);
}

function extractText(content: unknown): string {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content
    .map((block) =>
      isObj(block) && block.type === "text" && typeof block.text === "string"
        ? block.text
        : "",
    )
    .join("");
}

function extractThinking(content: unknown): string {
  if (!Array.isArray(content)) return "";
  return content
    .map((block) =>
      isObj(block) && block.type === "thinking" && typeof block.thinking === "string"
        ? block.thinking
        : "",
    )
    .join("\n");
}

function newUsage(): Usage {
  return { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, cost: 0, ctxTokens: 0, turns: 0 };
}

function newRun(id: string, agent: string, prompt: string, step?: number): RunState {
  return {
    id,
    agent,
    prompt: trunc(prompt.replace(/\s+/g, " ").trim(), 120) || "(empty)",
    step,
    status: "pending",
    finalText: "",
    textTail: "",
    thinkingTail: "",
    stderrTail: "",
    tools: [],
    usage: newUsage(),
  };
}

function cloneProgress(details: ProgressDetails): ProgressDetails {
  return {
    ...details,
    runs: details.runs.map((run) => ({
      ...run,
      tools: run.tools.map((tool) => ({ ...tool })),
      usage: { ...run.usage },
    })),
  };
}

function toolArgs(tool: ToolTrace) {
  try {
    return JSON.parse(tool.args) as Record<string, unknown>;
  } catch {
    return {};
  }
}

function summarizeToolArgs(name: string, args: unknown): string {
  const source = isObj(args) ? args : {};
  const summary: JsonObject = {};
  if ("path" in source) summary.path = oneLine(source.path, 240);
  if ("file_path" in source) summary.file_path = oneLine(source.file_path, 240);
  if ("command" in source) summary.command = oneLine(source.command, 240);
  if ("pattern" in source) summary.pattern = oneLine(source.pattern, 120);
  if ("limit" in source) summary.limit = source.limit;
  if ("offset" in source) summary.offset = source.offset;
  if (name === "edit" && Array.isArray(source.edits)) summary.edits = `${source.edits.length} edit(s)`;
  if (name === "write" && "content" in source)
    summary.content = `<${String(source.content ?? "").length} chars>`;
  const json = JSON.stringify(Object.keys(summary).length ? summary : { tool: name });
  return json.length <= MAX_TOOL_ARG_CHARS ? json : json.slice(0, MAX_TOOL_ARG_CHARS);
}

function toolBrief(tool: ToolTrace): string {
  const args = toolArgs(tool);
  if (tool.name === "read") return `read: ${oneLine(args.path || args.file_path, 80)}`;
  if (tool.name === "bash") return `bash: ${oneLine(args.command, 60)}`;
  if (tool.name === "write") return `write: ${oneLine(args.path || args.file_path, 80)}`;
  if (tool.name === "edit") return `edit: ${oneLine(args.path || args.file_path, 80)}`;
  if (tool.name === "grep") return `grep: ${oneLine(args.pattern, 50)}`;
  if (tool.name === "find") return `find: ${oneLine(args.pattern || "*", 50)}`;
  return oneLine(tool.name, 50);
}

function isSearchTool(tool: ToolTrace) {
  return tool.name === "read" || tool.name === "grep" || tool.name === "find";
}

function isMutationTool(tool: ToolTrace) {
  return tool.name === "edit" || tool.name === "write";
}

function bashCommand(tool: ToolTrace) {
  return String(toolArgs(tool).command || "").toLowerCase();
}

function isValidationCommand(tool: ToolTrace) {
  return /\b(test|typecheck|lint|build|gofmt|go test|npm run|pnpm|vitest|tsc)\b/.test(
    bashCommand(tool),
  );
}

function isInspectionCommand(tool: ToolTrace) {
  return /\b(rg|grep|find|git diff|git status|ls|tree)\b/.test(bashCommand(tool));
}

function thinkingIntent(value: string) {
  const source = value.toLowerCase();
  if (/error|failed|failure|panic|exception|报错|失败|错误|异常/.test(source))
    return "Analyzing failure cause";
  if (/test|verify|check|typecheck|lint|验证|测试|检查/.test(source))
    return "Planning verification steps";
  if (/plan|approach|design|strategy|方案|计划|思路|设计/.test(source))
    return "Structuring the implementation approach";
  if (/implement|change|edit|modify|refactor|实现|修改|重构/.test(source))
    return "Reasoning through code changes";
  if (/inspect|search|locate|read|context|定位|搜索|阅读|上下文/.test(source))
    return "Locating relevant context";
  return "";
}

function behaviorSummary(run: RunState) {
  if (run.status === "succeeded") return "Task completed and result returned";
  if (run.status === "failed") return "Task failed and error details were retained";
  if (run.status === "cancelled") return "Task was cancelled";
  const runningTool = run.tools.findLast((tool) => tool.status === "running");
  if (runningTool) {
    if (isMutationTool(runningTool)) return "Applying the plan to code";
    if (runningTool.name === "bash" && isValidationCommand(runningTool))
      return "Verifying whether the implementation passes";
    if (runningTool.name === "bash" && isInspectionCommand(runningTool))
      return "Inspecting current code state";
    if (isSearchTool(runningTool)) return "Locating relevant code and context";
    if (runningTool.name === "bash") return "Validating assumptions with commands";
    return "Using tools to advance the task";
  }
  const recent = run.tools.slice(-5);
  if (recent.some((tool) => tool.status === "failed")) return "Investigating tool or command failure";
  if (recent.some(isMutationTool)) return "Reviewing recent changes";
  if (recent.some((tool) => tool.name === "bash" && isValidationCommand(tool)))
    return "Analyzing verification results";
  if (
    recent.length >= 2 &&
    recent.every((tool) => isSearchTool(tool) || (tool.name === "bash" && isInspectionCommand(tool)))
  )
    return "Mapping code structure and impact";
  const intent = thinkingIntent(`${run.thinkingTail}\n${run.textTail}`);
  if (intent) return intent;
  return run.tools.length
    ? "Advancing the task and preparing next steps"
    : "Understanding the task and planning execution";
}

function totalUsage(details: ProgressDetails): Usage {
  const usage = newUsage();
  for (const run of details.runs) {
    usage.input += run.usage.input;
    usage.output += run.usage.output;
    usage.cacheRead += run.usage.cacheRead;
    usage.cacheWrite += run.usage.cacheWrite;
    usage.cost += run.usage.cost;
    usage.ctxTokens = Math.max(usage.ctxTokens, run.usage.ctxTokens);
    usage.turns += run.usage.turns;
  }
  return usage;
}

function activeRun(details: ProgressDetails) {
  return details.runs.find((run) => run.status === "running") ?? details.runs.at(-1);
}

function progressState(details: ProgressDetails) {
  const running = details.runs.filter((run) => run.status === "running").length;
  if (details.runs.some((run) => run.status === "failed")) return "failed";
  if (details.runs.some((run) => run.status === "cancelled")) return "cancelled";
  if (details.final) return "completed";
  return running ? `${running} running` : "pending";
}

function progressDone(details: ProgressDetails) {
  return details.runs.filter((run) => run.status !== "pending" && run.status !== "running").length;
}

function splitModelThinking(model?: string, fallbackThinking?: string) {
  const match = model?.match(/^(.*):(off|minimal|low|medium|high|xhigh|max)$/i);
  return {
    model: match ? match[1] : model,
    thinking: (match?.[2] ?? fallbackThinking)?.toLowerCase(),
  };
}

function modelLabel(run: RunState) {
  const parsed = splitModelThinking(run.model, run.thinking);
  if (!parsed.model) return undefined;
  return parsed.thinking && parsed.thinking !== "off"
    ? `${parsed.model}(${parsed.thinking})`
    : parsed.model;
}

function applyRunConfig(run: RunState, config: PiRunConfig) {
  const parsed = splitModelThinking(config.model, config.thinking);
  run.model = parsed.model;
  run.thinking = parsed.thinking;
}

function runElapsed(details: ProgressDetails, run: RunState) {
  const start = run.startedAt ?? details.startedAt;
  const end = run.finishedAt ?? (run.status === "running" ? Date.now() : details.updatedAt);
  return formatDuration(Math.max(0, end - start));
}

function runHeader(details: ProgressDetails, run: RunState) {
  const usage = formatUsage(run.usage, modelLabel(run)) || formatUsage(totalUsage(details));
  return `${run.agent} · ${progressDone(details)}/${details.runs.length} done · ${progressState(details)} · ${runElapsed(details, run)}${usage ? ` · ${usage}` : ""}`;
}

function summaryText(value: string) {
  return `${value.trim().replace(/[。.!?…]+$/u, "")}...`;
}

function toolIcon(status: ToolStatus) {
  return status === "running" ? "•" : status === "succeeded" ? "✓" : "✗";
}

function renderRunBlock(
  lines: string[],
  details: ProgressDetails,
  run: RunState,
  expanded: boolean,
) {
  const step = run.step ? `step ${run.step} · ` : "";
  lines.push(`  - ${step}${runHeader(details, run)}`);
  const summary = behaviorSummary(run);
  if (summary) lines.push(`    › ${summaryText(summary)}`);
  const visibleTools = expanded ? run.tools.slice(-8) : run.tools.slice(-1);
  for (const tool of visibleTools) lines.push(`    ${toolIcon(tool.status)} ${toolBrief(tool)}`);
  if (expanded && run.errorMessage) lines.push(`    ✗ ${oneLine(run.errorMessage, 120)}`);
}

function renderProgressCard(details: ProgressDetails, expanded: boolean, width: number): string[] {
  const run = activeRun(details);
  if (!run) return [];
  const spinner = ["◐", "◓", "◑", "◒"][Math.floor(Date.now() / 250) % 4]!;
  const icon = details.final
    ? details.runs.some((item) => item.status === "failed" || item.status === "cancelled")
      ? "✗"
      : "✓"
    : spinner;
  const elapsed = formatDuration((details.final ? details.updatedAt : Date.now()) - details.startedAt);
  const lines = [`${icon} subagent ${details.mode} · total ${elapsed}`];
  if (!expanded) {
    renderRunBlock(lines, details, run, false);
    lines.push("  Alt+O expand latest subagent card");
    return lines.map((line) => trunc(line, width));
  }
  for (const item of details.runs) renderRunBlock(lines, details, item, true);
  lines.push("  Alt+O collapse latest subagent card");
  const shown = lines.length > 48
    ? [...lines.slice(0, 47), `  … ${lines.length - 47} lines hidden`]
    : lines;
  return shown.map((line) => trunc(line, width));
}

function progressKey(details: ProgressDetails) {
  return details.runs
    .map((run) => {
      const tool = run.tools.at(-1);
      return [
        run.id,
        run.status,
        run.tools.length,
        tool?.id ?? "",
        tool?.status ?? "",
        run.usage.turns,
        run.usage.input,
        run.usage.output,
        run.usage.cacheRead,
        run.usage.cacheWrite,
        run.usage.ctxTokens,
        run.model ?? "",
        run.thinking ?? "",
        run.errorMessage ?? "",
      ].join("~");
    })
    .join("|");
}

function normalizeAgent(value: unknown) {
  const name = text(value);
  if (!name || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(name))
    throw new Error("subagent agent must be a safe role basename");
  return name;
}

function within(root: string, candidate: string) {
  const rel = relative(root, candidate);
  return rel === "" || (!rel.startsWith("..") && !isAbsolute(rel));
}

function hasEntry(path: string): boolean {
  try {
    lstatSync(path);
    return true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
    throw error;
  }
}

function builtinAgentsDir(): string {
  // Module-relative ../agents: works for the source tree (emma/), a project's
  // published .emma/, and the npm package's emma/ directory alike.
  return join(dirname(fileURLToPath(import.meta.url)), "..", "agents");
}

function loadAgent(root: string, agent: string): AgentDefinition {
  const projectRoot = realpathSync(root);
  const roots: Array<{ directory: string; owner: string }> = [
    { directory: join(projectRoot, ".pi", "agents"), owner: projectRoot },
    { directory: join(getAgentDir(), "agents"), owner: getAgentDir() },
    { directory: builtinAgentsDir(), owner: dirname(builtinAgentsDir()) },
  ];
  for (const { directory, owner } of roots) {
    if (!hasEntry(dirname(directory))) continue;
    if (!statSync(dirname(directory)).isDirectory())
      throw new Error("subagent role parent must be a directory");
    if (!hasEntry(directory)) continue;
    if (!statSync(directory).isDirectory())
      throw new Error("subagent agents path must be a directory");
    const ownerRoot = realpathSync(owner);
    const agentsRoot = realpathSync(directory);
    if (!within(ownerRoot, agentsRoot))
      throw new Error("subagent agents directory escapes its owner");
    const path = join(agentsRoot, `${agent}.md`);
    if (!hasEntry(path)) continue;
    const real = realpathSync(path);
    if (!within(agentsRoot, real)) throw new Error("subagent definition escapes its agents directory");
    if (!statSync(real).isFile()) throw new Error("subagent definition must be a file");
    return { ...parseFrontmatter(readFileSync(real, "utf8"), agent), path: real };
  }
  throw new Error(`subagent definition not found: ${agent}.md; searched ${roots.map((entry) => entry.directory).join(", ")}`);
}

function parseFrontmatter(raw: string, name: string): AgentDefinition {
  const match = raw.match(/^---\s*\r?\n([\s\S]*?)\r?\n---\s*\r?\n?/);
  const frontmatter = match?.[1] ?? "";
  const body = (match ? raw.slice(match[0].length) : raw).trim();
  const values: Record<string, string> = {};
  for (const line of frontmatter.split(/\r?\n/)) {
    const item = line.match(/^([A-Za-z][A-Za-z0-9_-]*)\s*:\s*(.*)$/);
    if (item) values[item[1]!.toLowerCase()] = item[2]!.trim();
  }
  const list = (value?: string) => {
    if (value === undefined) return [];
    const inner = value.startsWith("[") && value.endsWith("]") ? value.slice(1, -1) : value;
    return inner
      .split(",")
      .map((item) => item.trim().replace(/^['"]|['"]$/g, "").toLowerCase())
      .filter(Boolean);
  };
  const tools = list(values.tools);
  if (!body) throw new Error(`subagent definition is empty: ${name}`);
  if (!tools.length) throw new Error(`subagent definition must declare non-empty tools: ${name}`);
  return {
    name,
    body,
    model: text(values.model) ?? undefined,
    thinking: text(values.thinking) ?? undefined,
    tools,
    description: text(values.description) ?? undefined,
    declaredName: text(values.name) ?? undefined,
  };
}

export interface EmmaSubagentAgentDefinition extends AgentDefinition {}

export function loadEmmaSubagentAgent(
  root: string,
  agentName: string,
): EmmaSubagentAgentDefinition {
  const name = normalizeAgent(agentName);
  return loadAgent(root, name);
}

// Tools a custom role may declare and still be exposed for autonomous
// delegation: children run without Emma's stage write guard, so anything
// capable of mutation stays name-invoked only (user naming = authorization).
export const READ_ONLY_AGENT_TOOLS: ReadonlySet<string> = new Set([
  "read",
  "grep",
  "find",
  "ls",
  "search",
  "web_search",
  "source_check",
  "fetch_content",
  "get_search_content",
]);

export interface EmmaSubagentAgentSummary {
  name: string;
  description: string;
  declaredName?: string;
  tools: string[];
  origin: "project" | "global";
}

export function listEmmaSubagentAgents(root: string): EmmaSubagentAgentSummary[] {
  const projectRoot = realpathSync(root);
  const roots: Array<[string, "project" | "global"]> = [
    [join(projectRoot, ".pi", "agents"), "project"],
    [join(getAgentDir(), "agents"), "global"],
  ];
  const seen = new Set<string>();
  const agents: EmmaSubagentAgentSummary[] = [];
  for (const [directory, origin] of roots) {
    try {
      if (!hasEntry(directory) || !statSync(directory).isDirectory()) continue;
    } catch {
      // Broken symlink or vanished directory: nothing to scan here.
      continue;
    }
    let entries;
    try {
      entries = readdirSync(directory, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const entry of entries) {
      if (!entry.isFile() || !entry.name.endsWith(".md")) continue;
      const name = entry.name.slice(0, -3);
      if (!name || seen.has(name)) continue;
      if (!/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(name)) continue;
      // A project name shadows the global one whether or not it parses:
      // loadAgent resolves project-first and never falls back on parse errors.
      seen.add(name);
      try {
        const definition = parseFrontmatter(readFileSync(join(directory, entry.name), "utf8"), name);
        agents.push({
          name,
          description: definition.description ?? "",
          ...(definition.declaredName ? { declaredName: definition.declaredName } : {}),
          tools: definition.tools,
          origin,
        });
      } catch {
        // Roles that fail to parse are not callable; they stay out of the roster.
      }
    }
  }
  return agents;
}

export interface EmmaSubagentRosterEntry {
  name: string;
  description: string;
  origin: "project" | "global";
}

export function emmaSubagentRoster(root: string): EmmaSubagentRosterEntry[] {
  return listEmmaSubagentAgents(root)
    .filter(
      (agent) =>
        agent.description.trim().length > 0 &&
        agent.declaredName === agent.name &&
        agent.tools.length > 0 &&
        agent.tools.every((tool) => READ_ONLY_AGENT_TOOLS.has(tool)),
    )
    .map((agent) => ({ name: agent.name, description: agent.description.trim(), origin: agent.origin }));
}

export function emmaSubagentRosterLine(root: string): string {
  const roster = emmaSubagentRoster(root);
  if (roster.length === 0) return "";
  return [
    "Custom read-only agents (independent tasks: use unique lowercase-kebab-case channel/worker IDs with load_tools(group=channels), then channel(action=spawn,channel=<unique-task-id>,worker=<unique-task-id>,agent=<name>,text=<task>); immediate-result tasks or non-kebab agent names: load_tools(group=subagents), then subagent(agent=<name>,prompt=<task>)):",
    ...roster.map((entry) => `- ${entry.name} — ${entry.description}`),
  ].join("\n");
}

export function resolveEmmaPiCli(): { command: string; args: string[] } {
  return resolvePiCli();
}

// TRELLIS DIRECT PORT resumes: resolvePiCli() through subprocess/event runtime.
function resolvePiCli(): { command: string; args: string[] } {
  const envCli = text(process.env.EMMA_PI_CLI_JS);
  if (envCli) {
    const path = resolve(envCli);
    if (!isFile(path)) throw new Error(`EMMA_PI_CLI_JS missing: ${path}`);
    return { command: process.execPath, args: [path] };
  }
  const candidates: string[] = [];
  for (const arg of process.argv) {
    if (/pi-coding-agent[\\/]dist[\\/]cli\.js$/i.test(arg)) candidates.push(resolve(arg));
  }
  const prefix = text(process.env.npm_config_prefix) ?? text(process.env.NPM_CONFIG_PREFIX);
  const appData = text(process.env.APPDATA);
  const pathValue = process.env.PATH ?? process.env.Path ?? "";
  const addBase = (base: string) => {
    for (const segments of PI_CLI_SEGMENTS) candidates.push(join(base, ...segments));
  };
  if (prefix) {
    addBase(prefix);
    addBase(join(prefix, "lib"));
  }
  if (appData) addBase(join(appData, "npm"));
  for (const entry of pathValue.split(delimiter)) {
    const path = entry.trim();
    if (!path) continue;
    addBase(path);
    addBase(dirname(path));
    addBase(join(dirname(path), "lib"));
  }
  for (const candidate of [...new Set(candidates)]) {
    if (isFile(candidate)) return { command: process.execPath, args: [candidate] };
  }
  return { command: "pi", args: [] };
}

function normalizedThinking(value: unknown) {
  const result = typeof value === "string" ? value.trim().toLowerCase() : "";
  return THINKING_LEVELS.includes(result) ? result : undefined;
}

export function resolveRunConfig(
  input: SubagentInput,
  agent: AgentDefinition,
  inheritedThinking?: string,
  inheritedModel?: string,
  roleOverride?: RoleOverride,
): PiRunConfig {
  const suffix = /:(off|minimal|low|medium|high|xhigh|max)$/i;
  const inputModel = text(input.model);
  const overrideModel = text(roleOverride?.model);
  const rawModel = inputModel ?? overrideModel ?? agent.model ?? text(inheritedModel) ?? undefined;
  const thinking =
    normalizedThinking(input.thinking) ??
    normalizedThinking(inputModel?.match(suffix)?.[1]) ??
    normalizedThinking(roleOverride?.thinking) ??
    normalizedThinking(agent.thinking) ??
    normalizedThinking(agent.model?.match(suffix)?.[1]) ??
    normalizedThinking(inheritedThinking);
  const baseModel = rawModel?.replace(suffix, "");
  const provider = inputModel || !process.env[SUBAGENT_CONTROL_DIR_ENV]
    ? undefined
    : roleOverride?.provider;
  return {
    model: provider?.model ?? (baseModel && thinking && thinking !== "off" ? `${baseModel}:${thinking}` : baseModel || rawModel),
    thinking,
    tools: agent.tools,
    ...(provider ? { provider } : {}),
  };
}

export function buildPiArgs(config: PiRunConfig, controlEnabled = false) {
  const args = ["--mode", "json", "-p", "--no-session"];
  if (controlEnabled) args.push("--extension", controlExtensionPath());
  if (config.model && !config.provider) args.push("--model", config.model);
  if (config.thinking === "off" || (!config.model?.match(/:(off|minimal|low|medium|high|xhigh|max)$/i) && config.thinking))
    args.push("--thinking", config.thinking);
  args.push("--tools", config.tools.join(","));
  return args;
}

class BoundedBufferCollector {
  private chunks: Buffer[] = [];
  private length = 0;
  private truncated = 0;

  constructor(private max: number) {}

  append(buffer: Buffer) {
    if (buffer.length >= this.max) {
      this.truncated += this.length + buffer.length - this.max;
      this.chunks = [buffer.subarray(buffer.length - this.max)];
      this.length = this.max;
      return;
    }
    this.chunks.push(buffer);
    this.length += buffer.length;
    while (this.length > this.max) {
      const first = this.chunks[0]!;
      if (first.length <= this.length - this.max) {
        this.chunks.shift();
        this.length -= first.length;
        this.truncated += first.length;
      } else {
        const overflow = this.length - this.max;
        this.chunks[0] = first.subarray(overflow);
        this.length -= overflow;
        this.truncated += overflow;
        break;
      }
    }
  }

  toString() {
    const body = Buffer.concat(this.chunks, this.length).toString("utf8");
    return this.truncated ? `[${this.truncated} bytes truncated]\n${body}` : body;
  }
}

// Build the child's explicit role and task prompt.
function buildPrompt(agent: AgentDefinition, prompt: string) {
  return [
    "## Subagent Definition",
    ...(agent.path ? [`Agent definition file: ${JSON.stringify(agent.path)}`] : []),
    agent.body,
    "",
    "## Delegated Task",
    prompt,
  ].join("\n");
}

function parseJsonEvent(line: string): JsonObject | null {
  const value = line.trim();
  if (!value) return null;
  const start = value.indexOf("{");
  if (start < 0) return null;
  try {
    const parsed = JSON.parse(value.slice(start));
    return isObj(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

function applyEvent(run: RunState, event: JsonObject): boolean {
  const type = typeof event.type === "string" ? event.type : "";
  if (type === "agent_start" || type === "turn_start") {
    run.status = "running";
    run.startedAt ??= Date.now();
    return true;
  }
  // PI 0.84 COMPATIBILITY PATCH: JSON-mode exit status does not encode model failure.
  if (type === "message_start" && isObj(event.message) && event.message.role === "assistant") {
    if (run.controlStatus === "accepted" && run.controlRevision
      && run.controlActiveRevision !== run.controlRevision) {
      run.controlActiveRevision = run.controlRevision;
      run.controlTargetModel = run.requestedModel;
    }
    run.finalText = "";
    run.stopReason = undefined;
    run.errorMessage = undefined;
    return true;
  }
  if (type === "message_update") {
    const update = isObj(event.assistantMessageEvent) ? event.assistantMessageEvent : null;
    if (!update || typeof update.delta !== "string") return false;
    if (update.type === "thinking_delta") {
      run.thinkingTail = appendTail(run.thinkingTail, update.delta, MAX_TAIL);
      return true;
    }
    if (update.type === "text_delta") {
      run.textTail = appendTail(run.textTail, update.delta, MAX_TAIL);
      return true;
    }
    return false;
  }
  if (type === "message_end" && isObj(event.message)) {
    const message = event.message;
    if (message.role !== "assistant") return false;
    run.usage.turns += 1;
    const usage = isObj(message.usage) ? message.usage : null;
    const cost = isObj(usage?.cost) ? usage.cost : null;
    run.usage.input += numberValue(usage?.input);
    run.usage.output += numberValue(usage?.output);
    run.usage.cacheRead += numberValue(usage?.cacheRead);
    run.usage.cacheWrite += numberValue(usage?.cacheWrite);
    run.usage.cost += numberValue(cost?.total);
    run.usage.ctxTokens = numberValue(usage?.totalTokens);
    const thinking = extractThinking(message.content);
    if (thinking) run.thinkingTail = appendTail("", thinking, MAX_TAIL);
    const assistantText = extractText(message.content);
    run.stopReason = typeof message.stopReason === "string" ? message.stopReason : undefined;
    run.finalText = run.stopReason === "stop" ? assistantText : "";
    run.textTail = appendTail("", assistantText, MAX_TAIL);
    if (typeof message.model === "string") {
      const parsed = splitModelThinking(message.model, run.thinking);
      run.lastUsedModel = parsed.model;
      run.lastUsedThinking = parsed.thinking;
      const controlled = Boolean(run.controlRevision && run.controlStatus === "accepted");
      const target = run.controlTargetModel;
      const matchesTarget = !target || parsed.model === target || parsed.model?.endsWith(`/${target.split("/").at(-1)}`);
      const applied = controlled && run.controlActiveRevision === run.controlRevision && matchesTarget;
      if (!controlled || applied) {
        run.model = parsed.model;
        run.thinking = parsed.thinking;
        if (applied) run.controlStatus = "applied";
      }
    }
    run.errorMessage = text(message.errorMessage) ?? undefined;
    return true;
  }
  if (type === "tool_execution_start") {
    const id = typeof event.toolCallId === "string" ? event.toolCallId : hash(`${Date.now()}`);
    const name = typeof event.toolName === "string" ? event.toolName : "tool";
    const args = summarizeToolArgs(name, event.args);
    const existing = run.tools.findIndex((tool) => tool.id === id);
    if (existing >= 0) run.tools[existing] = { ...run.tools[existing]!, args, status: "running" };
    else run.tools.push({ id, name, args, status: "running", startedAt: Date.now() });
    if (run.tools.length > MAX_TOOLS) run.tools.splice(0, run.tools.length - MAX_TOOLS);
    return true;
  }
  if (type === "tool_execution_end") {
    const id = typeof event.toolCallId === "string" ? event.toolCallId : "";
    const index = run.tools.findIndex((tool) => tool.id === id);
    if (index >= 0)
      run.tools[index] = {
        ...run.tools[index]!,
        status: event.isError ? "failed" : "succeeded",
        finishedAt: Date.now(),
      };
    return true;
  }
  if (type === "agent_end") {
    run.finishedAt = Date.now();
    return true;
  }
  return false;
}

function runPi(
  root: string,
  prompt: string,
  config: PiRunConfig,
  state: RunState,
  emit: () => void,
  signal?: AbortSignal,
  childContext?: ChildRunContext,
): Promise<{ output: string; failed: boolean }> {
  return new Promise((resolveResult) => {
    const childKey = `${hash(`${state.id}-${Date.now()}-${Math.random()}`)}-${state.id.slice(-24)}`;
    const control = createChildControl(process.env[SUBAGENT_CONTROL_DIR_ENV], childKey);
    if (control) {
      state.childKey = control.childKey;
      state.controlStatus = "pending";
      state.requestedModel = config.model;
      state.requestedThinking = config.thinking;
      state.controlRevision = 0;
    }
    const publishChildState = () => {
      if (!control || !childContext || !state.childKey) return;
      const lifecycle = state.status === "succeeded"
        ? "completed"
        : state.status === "failed"
          ? "failed"
          : state.status === "cancelled"
            ? "stopped"
            : state.status === "running"
              ? "running"
              : "pending";
      try {
        childContext.events.emit(EMMA_CHILD_PUBLISH_EVENT, {
          version: 1,
          sessionId: childContext.sessionId,
          childKey: state.childKey,
          update: {
            type: "state",
            name: state.agent,
            lifecycle,
            startedAt: state.startedAt ?? Date.now(),
            updatedAt: Date.now(),
            ...(state.model ? { model: state.model } : {}),
            ...(state.thinking ? { thinking: state.thinking } : {}),
            ...(state.requestedModel ? { requestedModel: state.requestedModel } : {}),
            ...(state.requestedThinking ? { requestedThinking: state.requestedThinking } : {}),
            ...(state.lastUsedModel ? { lastUsedModel: state.lastUsedModel } : {}),
            ...(state.lastUsedThinking ? { lastUsedThinking: state.lastUsedThinking } : {}),
            ...(state.controlStatus ? { controlStatus: state.controlStatus } : {}),
            ...(state.controlRevision ? { controlRevision: state.controlRevision } : {}),
          },
        });
      } catch {}
    };
    if (signal?.aborted) {
      state.status = "cancelled";
      state.errorMessage = "cancelled";
      state.finishedAt = Date.now();
      removeChildControl(control);
      publishChildState();
      emit();
      resolveResult({ output: "cancelled", failed: true });
      return;
    }
    let child: ReturnType<typeof spawn>;
    try {
      const invocation = resolvePiCli();
      child = spawn(invocation.command, [...invocation.args, ...buildPiArgs(config, Boolean(control))], {
        cwd: root,
        env: {
          ...process.env,
          EMMA_SUBAGENT_CHILD: "1",
          ...(control ? {
            [SUBAGENT_CHILD_KEY_ENV]: control.childKey,
            [SUBAGENT_CONTROL_FILE_ENV]: control.commandFile,
            [SUBAGENT_ACK_FILE_ENV]: control.ackFile,
            [SUBAGENT_READY_FILE_ENV]: control.readyFile,
            [SUBAGENT_CONTROL_EXTENSION_ENV]: controlExtensionPath(),
            [SUBAGENT_INITIAL_CONFIG_ENV]: JSON.stringify({
              model: config.model,
              thinking: config.thinking,
              provider: config.provider,
            }),
          } : {}),
        },
        stdio: ["pipe", "pipe", "pipe"],
        windowsHide: true,
      });
    } catch (error) {
      state.status = "failed";
      state.errorMessage = error instanceof Error ? error.message : String(error);
      state.finishedAt = Date.now();
      removeChildControl(control);
      emit();
      resolveResult({ output: state.errorMessage, failed: true });
      return;
    }

    const stdout = new BoundedBufferCollector(MAX_STDOUT);
    const stderr = new BoundedBufferCollector(MAX_STDERR);
    let buffer = "";
    let settled = false;
    let aborted = false;
    let protocolSettled = false;
    let protocolKillSent = false;
    let killTimer: ReturnType<typeof setTimeout> | null = null;
    let settledExitTimer: ReturnType<typeof setTimeout> | null = null;
    let settledHardKillTimer: ReturnType<typeof setTimeout> | null = null;
    const clearSettledExitTimers = () => {
      if (settledExitTimer) clearTimeout(settledExitTimer);
      if (settledHardKillTimer) clearTimeout(settledHardKillTimer);
      settledExitTimer = null;
      settledHardKillTimer = null;
    };
    const startSettledExitDrain = () => {
      if (protocolSettled || settled || aborted) return;
      protocolSettled = true;
      settledExitTimer = setTimeout(() => {
        if (settled || aborted || child.exitCode !== null) return;
        try {
          protocolKillSent = child.kill("SIGTERM") || protocolKillSent;
        } catch (error) {
          fail(error);
          return;
        }
        settledHardKillTimer = setTimeout(() => {
          if (settled || aborted || child.exitCode !== null) return;
          try {
            protocolKillSent = child.kill("SIGKILL") || protocolKillSent;
          } catch (error) {
            fail(error);
          }
        }, SETTLED_HARD_KILL_MS);
        settledHardKillTimer.unref?.();
      }, SETTLED_EXIT_GRACE_MS);
      settledExitTimer.unref?.();
    };
    const abort = () => {
      aborted = true;
      clearSettledExitTimers();
      try {
        child.kill();
      } catch (error) {
        fail(error);
        return;
      }
      killTimer = setTimeout(() => {
        try {
          if (!settled && child.exitCode === null) child.kill("SIGKILL");
        } catch (error) {
          fail(error);
        }
      }, ABORT_KILL_GRACE_MS);
      killTimer.unref?.();
    };
    const pollAck = () => {
      if (!control) return;
      const ack = readControlAck(control.ackFile, control.childKey);
      if (!ack) return;
      if (state.controlRevision !== undefined && ack.revision < state.controlRevision) return;
      state.controlStatus = ack.status;
      state.controlRevision = ack.revision;
      if (ack.requested?.model) state.requestedModel = ack.requested.model;
      if (ack.requested?.thinking) state.requestedThinking = ack.requested.thinking;
      if (ack.selected?.model) state.model = ack.selected.model;
      if (ack.selected?.thinking) state.thinking = ack.selected.thinking;
      if (ack.lastUsed?.model) state.lastUsedModel = ack.lastUsed.model;
      if (ack.lastUsed?.thinking) state.lastUsedThinking = ack.lastUsed.thinking;
      emitChildState();
    };
    const ackTimer = control ? setInterval(pollAck, 250) : undefined;
    const clearAckTimer = () => {
      if (ackTimer) clearInterval(ackTimer);
    };
    const waitForReady = async (): Promise<boolean> => {
      if (!control || !config.provider) return true;
      const deadline = Date.now() + 10_000;
      while (!settled && Date.now() < deadline) {
        if (existsSync(control.readyFile)) return true;
        await new Promise((resolveReady) => setTimeout(resolveReady, 25));
      }
      return existsSync(control.readyFile);
    };

    const done = (value: { output: string; failed: boolean }) => {
      if (settled) return;
      settled = true;
      if (killTimer) clearTimeout(killTimer);
      clearSettledExitTimers();
      clearAckTimer();
      signal?.removeEventListener("abort", abort);
      publishChildState();
      removeChildControl(control);
      emit();
      resolveResult(value);
    };
    const fail = (error: unknown) => {
      if (settled) return;
      state.status = aborted ? "cancelled" : "failed";
      state.errorMessage = error instanceof Error ? error.message : String(error);
      state.finishedAt = Date.now();
      try {
        if (child.exitCode === null) child.kill();
      } catch {}
      done({ output: state.errorMessage, failed: true });
    };
    const guard = <T extends unknown[]>(handler: (...args: T) => void) =>
      (...args: T) => {
        if (settled) return;
        try {
          handler(...args);
        } catch (error) {
          fail(error);
        }
      };
    signal?.addEventListener("abort", abort, { once: true });
    state.status = "running";
    state.startedAt = Date.now();
    publishChildState();
    emit();
    const processLine = (line: string) => {
      const event = parseJsonEvent(line);
      if (!event) return;
      if (applyEvent(state, event)) {
        publishChildState();
        emit();
      }
      if (event.type === "agent_settled") startSettledExitDrain();
    };
    child.stdout?.on("data", guard((data: Buffer) => {
      stdout.append(data);
      buffer += data.toString("utf8");
      if (buffer.length > MAX_LINE_BUFFER) buffer = buffer.slice(-MAX_LINE_BUFFER);
      const lines = buffer.split(/\r?\n/);
      buffer = lines.pop() ?? "";
      for (const line of lines) processLine(line);
    }));
    child.stdout?.on("error", fail);
    child.stderr?.on("data", guard((data: Buffer) => {
      stderr.append(data);
      state.stderrTail = appendTail(state.stderrTail, data.toString("utf8"), MAX_TAIL);
    }));
    child.stderr?.on("error", fail);
    child.stdin?.on("error", (error: Error & { code?: string }) => {
      if (!aborted && error.code !== "EPIPE") fail(error);
    });
    child.on("error", fail);
    child.on("exit", clearSettledExitTimers);
    child.on("close", guard((code) => {
      if (buffer.trim()) processLine(buffer);
      const out = stdout.toString();
      const err = stderr.toString();
      state.stderrTail = appendTail("", err, MAX_TAIL);
      state.finishedAt = Date.now();
      if (aborted) {
        state.status = "cancelled";
        state.errorMessage = "cancelled";
      } else if (code !== 0 && !(protocolSettled && protocolKillSent)) {
        state.status = "failed";
        state.errorMessage = err.trim() || out.trim() || `exit ${code ?? "?"}`;
      } else if (state.stopReason !== "stop" || state.errorMessage || !state.finalText.trim()) {
        state.status = state.stopReason === "aborted" ? "cancelled" : "failed";
        state.errorMessage ||= `Subagent incomplete: ${state.stopReason === "stop"
          ? "no final assistant text"
          : `assistant stop reason ${state.stopReason ?? "missing"}`}`;
      } else {
        state.status = "succeeded";
      }
      done({
        output: state.status === "succeeded" ? state.finalText : state.errorMessage!,
        failed: state.status !== "succeeded",
      });
    }));
    void (async () => {
      if (!await waitForReady()) {
        fail(new Error("subagent provider initialization timed out"));
        return;
      }
      if (!settled) child.stdin?.end(prompt);
    })();
  });
}

function validateInput(raw: SubagentInput) {
  const input = {
    ...raw,
    prompt: raw.prompt ?? undefined,
    prompts: raw.prompts ?? undefined,
    model: raw.model ?? undefined,
    thinking: raw.thinking ?? undefined,
  };
  const mode = input.mode ?? "single";
  if (!(["single", "parallel", "chain"] as string[]).includes(mode))
    throw new Error(`unsupported subagent mode: ${mode}`);
  if (mode === "single") {
    if (input.prompts !== undefined || typeof input.prompt !== "string" || !input.prompt.trim())
      throw new Error("single requires non-empty prompt and no prompts");
  } else if (input.prompt !== undefined || !Array.isArray(input.prompts) ||
    input.prompts.length < 1 || input.prompts.length > MAX_PARALLEL_PROMPTS ||
    input.prompts.some((item) => typeof item !== "string" || !item.trim())) {
    throw new Error(`parallel/chain require 1-${MAX_PARALLEL_PROMPTS} non-empty prompts and no prompt`);
  }
  if (input.model !== undefined && (typeof input.model !== "string" || !input.model.trim()))
    throw new Error("subagent model must be non-empty when provided");
  if (input.thinking !== undefined && !THINKING_LEVELS.includes(input.thinking))
    throw new Error("unsupported subagent thinking level");
  return { ...input, mode, prompt: input.prompt?.trim(), prompts: input.prompts?.map((item) => item.trim()) };
}

// TRELLIS DIRECT PORT: single/parallel/chain orchestration.
export async function runEmmaSubagent(options: RunEmmaSubagentOptions): Promise<SubagentResult> {
  const root = resolve(options.root);
  const input = validateInput(options.input);
  const agentName = normalizeAgent(input.agent);
  const agent = options.agentDefinition === undefined
    ? loadAgent(root, agentName)
    : parseFrontmatter(options.agentDefinition, agentName);
  const roleScope = options.roleScope ?? (
    agent.path && resolve(agent.path).startsWith(resolve(root, ".pi", "agents"))
      ? "project"
      : "global"
  );
  const roleOverride = options.agentDefinition === undefined
    ? readRoleOverride(options.defaultsFile ?? process.env[SUBAGENT_DEFAULTS_ENV], roleScope, agentName)
    : undefined;
  const config = resolveRunConfig(
    input,
    agent,
    options.inheritedThinking,
    options.inheritedModel,
    roleOverride,
  );
  const startedAt = Date.now();
  const details: ProgressDetails = {
    kind: "emma-subagent-progress",
    agent: agentName,
    mode: input.mode!,
    startedAt,
    updatedAt: startedAt,
    final: false,
    runs: [],
  };
  let lastEmit = 0;
  let lastPartialKey = "";
  let closed = false;
  let updatesEnabled = true;
  const pushPartial = (force = false) => {
    if (closed || !options.onUpdate || !updatesEnabled) return;
    const key = progressKey(details);
    if (!force && key === lastPartialKey) return;
    lastPartialKey = key;
    try {
      const progress = cloneProgress(details);
      options.onUpdate(textResult("subagent running", progress));
    } catch {
      updatesEnabled = false;
    }
  };
  const emit = (force = false) => {
    const now = Date.now();
    if (!force && now - lastEmit < THROTTLE_MS) return;
    lastEmit = now;
    details.updatedAt = now;
    pushPartial(force);
  };
  const finish = (output: string, failed: boolean) => {
    closed = true;
    details.final = true;
    details.updatedAt = Date.now();
    return { output, details: cloneProgress(details), failed };
  };
  const promptFor = (task: string) => buildPrompt(agent, task);
  const childContext = options.events && options.sessionId
    ? { events: options.events, sessionId: options.sessionId }
    : undefined;
  try {
    if (input.mode === "parallel") {
      const prompts = input.prompts ?? [input.prompt!];
      details.runs = prompts.map((prompt, index) => {
        const run = newRun(`${agentName}-${index + 1}`, agentName, prompt);
        applyRunConfig(run, config);
        return run;
      });
      emit(true);
      const results = await Promise.all(
        prompts.map((prompt, index) =>
          runPi(root, promptFor(prompt), config, details.runs[index]!, emit, options.signal, childContext),
        ),
      );
      return finish(
        results.map((result) => result.output).join("\n\n---\n\n"),
        results.some((result) => result.failed),
      );
    }
    if (input.mode === "chain") {
      const prompts = input.prompts ?? [input.prompt!];
      let previous = "";
      let failed = false;
      for (let index = 0; index < prompts.length; index++) {
        const prompt = prompts[index]!;
        const run = newRun(`${agentName}-${index + 1}`, agentName, prompt, index + 1);
        applyRunConfig(run, config);
        details.runs.push(run);
        emit(true);
        const delegated = previous ? `${prompt}\n\nPrevious output:\n${previous}` : prompt;
        const result = await runPi(root, promptFor(delegated), config, run, emit, options.signal, childContext);
        previous = result.output;
        failed ||= result.failed;
        if (result.failed) break;
      }
      return finish(previous, failed);
    }
    const run = newRun(`${agentName}-1`, agentName, input.prompt!);
    applyRunConfig(run, config);
    details.runs = [run];
    emit(true);
    const result = await runPi(root, promptFor(input.prompt!), config, run, emit, options.signal, childContext);
    return finish(result.output, result.failed);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    const run = activeRun(details);
    if (run) {
      run.status = "failed";
      run.errorMessage = message;
      run.finishedAt = Date.now();
    }
    return finish(message, true);
  }
}

function contextModelRef(context?: PiExtensionContext) {
  const provider = text(context?.model?.provider);
  const model = text(context?.model?.id);
  return provider && model ? `${provider}/${model}` : undefined;
}

// Public tool registration; the Pi plugin owns discovery and activation.
export default function subagentExtension(pi: {
  registerTool?: (tool: JsonObject) => void;
  registerShortcut?: (
    key: string,
    options: { description?: string; handler: (context: PiExtensionContext) => unknown },
  ) => void;
  on?: (
    event: string,
    handler: (event: unknown, context?: PiExtensionContext) => unknown,
  ) => void;
  getThinkingLevel?: () => string;
  events?: ChildEventBus;
}): void {
  if (
    process.env.EMMA_SUBAGENT_CHILD === "1" ||
    process.env.EMMA_CHANNEL_WORKER === "1"
  )
    return;
  const toggleDetail = (context: PiExtensionContext) => {
    const id = activeSubagentToolCallId;
    const card = id ? nativeCards.get(id) : undefined;
    if (!card) {
      context.ui?.notify?.("No subagent card to toggle yet.", "warning");
      return;
    }
    card.state.localExpanded = card.state.localExpanded !== true;
    card.invalidate();
  };
  pi.registerShortcut?.("alt+o", {
    description: "Toggle latest subagent card details",
    handler: async (context) => toggleDetail(context),
  });
  pi.registerTool?.({
    name: "subagent",
    label: "Subagent",
    description: "One-shot Pi agent using role defaults. Calls do not share parent or prior-call conversation; include needed context. No live messaging. Cancelling this call stops all its children. Unused fields: null.",
    parameters: {
      type: "object",
      additionalProperties: false,
      properties: {
        agent: { type: "string", description: `Name without .md. Read <name>.md in .pi/agents/ first, then ${join(getAgentDir(), "agents").replace(/\\/g, "/")}/; same-name project or user roles override builtins.` },
        prompt: { type: ["string", "null"], minLength: 1, description: "Single task; null otherwise." },
        mode: { type: ["string", "null"], enum: ["single", "parallel", "chain", null], description: "Default single. Parallel/chain share one role/config. Chain passes previous output; failure stops it." },
        prompts: { type: ["array", "null"], items: { type: "string", minLength: 1 }, minItems: 1, maxItems: MAX_PARALLEL_PROMPTS, description: "Required for parallel/chain; null for single." },
      },
      required: ["agent"],
    },
    execute: async (
      id: string,
      input: SubagentInput,
      signal?: AbortSignal,
      onUpdate?: (result: PiToolResult) => void,
      context?: PiExtensionContext,
    ) => {
      for (const key of Object.keys(input)) {
        if (!["agent", "prompt", "prompts", "mode"].includes(key))
          throw new Error(`Unsupported public subagent field: ${key}`);
      }
      activeSubagentToolCallId = id;
      const result = await runEmmaSubagent({
        root: context?.cwd ?? process.cwd(),
        input,
        signal,
        onUpdate,
        inheritedThinking: pi.getThinkingLevel?.(),
        inheritedModel: contextModelRef(context),
        events: pi.events,
        sessionId: context?.sessionManager?.getSessionId?.(),
      });
      return textResult(result.output, result.details);
    },
    renderCall: () => ({ render: () => [], invalidate() {} }),
    renderResult: (
      result: PiToolResult,
      _options?: { expanded?: boolean; isPartial?: boolean },
      _theme?: unknown,
      context?: unknown,
    ) => {
      const data = isObj(context) ? context : null;
      const toolCallId = text(data?.toolCallId);
      const state = isObj(data?.state) ? data.state : null;
      const invalidate = typeof data?.invalidate === "function" ? (data.invalidate as () => void) : null;
      const progress = isProgressDetails(result?.details) ? result.details : null;
      if (toolCallId && state && invalidate) {
        rememberNativeCard(toolCallId, {
          state,
          invalidate,
          updatedAt: progress?.updatedAt ?? Date.now(),
        });
      }
      return {
        render(width: number) {
          const safeWidth = isFiniteNumber(width) ? Math.max(1, Math.floor(width)) : 80;
          try {
            if (progress)
              return renderProgressCard(
                progress,
                state?.localExpanded === true,
                safeWidth,
              );
          } catch {
            // Pi renders returned components outside its renderer-construction try/catch.
          }
          return [trunc(resultText(result), safeWidth)];
        },
        invalidate() {},
      };
    },
  });
  pi.on?.("session_shutdown", () => {
    nativeCards.clear();
    activeSubagentToolCallId = null;
  });
  pi.on?.("tool_result", (event) => {
    const result = event as { toolName?: string; details?: unknown };
    if (
      result.toolName === "subagent" &&
      isProgressDetails(result.details) &&
      result.details.runs.some(
        (run) => run.status === "failed" || run.status === "cancelled",
      )
    )
      return { isError: true };
    return undefined;
  });
}
