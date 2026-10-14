import { createRequire } from "node:module";
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { withFileMutationQueue, type ExtensionAPI, type ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import { saveQuestionnaireConfig } from "./questionnaire/config.js";
import {
  PREWARM_DELAY_MS,
  prewarmQuestionnaire,
  runQuestionnaire,
} from "./questionnaire/execute.js";
import { registerAskEntryRenderer } from "./questionnaire/inline-entry.js";
import {
  initializeLocale,
  localeOptions,
  setLocale,
  t,
} from "./questionnaire/i18n.js";
import type {
  MinimumOptions,
  QuestionParams as QuestionnaireParams,
  QuestionnaireResult,
} from "./questionnaire/tool/types.js";
import {
  MAX_HEADER_LENGTH,
  MAX_LABEL_LENGTH,
} from "./questionnaire/tool/types.js";
import { createGoalAutonomy } from "./goal-autonomy.js";
import { registerResume } from "./resume.js";

const require = createRequire(import.meta.url);
const helper = require("./helper.cjs") as {
  appendRoutingLog: (
    projectDir: string,
    piSessionId: string,
    info: SessionInfo,
  ) => void;
  appendRoutingNext: (
    projectDir: string,
    piSessionId: string,
    command: string,
    intent: string,
    state?: string,
  ) => void;
  buildBeforeAgentStartResult: (
    systemPrompt: string,
    projectDir: string,
    piSessionId: string,
    emmaRoot: string,
    info?: SessionInfo,
  ) => { systemPrompt: string };
  commandNames: (emmaRoot: string) => string[];
  displayPath: (projectDir: string, file: string) => string;
  guardToolCall: (
    event: unknown,
    projectDir: string,
    piSessionId: string,
    emmaRoot: string,
  ) => { block: true; reason: string } | undefined;
  handleSessionStart: (
    projectDir: string,
    piSessionId: string,
    reason: string,
  ) => SessionInfo;
  noSessionRouteRule: () => string;
  noSessionRouteTable: () => string;
  applyNoSessionMarker: (
    messages: unknown,
  ) => unknown[] | undefined;
  sessionStatus: (projectDir: string, piSessionId: string) => SessionInfo;
};
const workflow = require("./workflow.cjs") as {
  adoptSession: (options: WorkflowOptions & { session: string }) => AdoptResult;
  listResumableSessions: (
    projectDir: string,
    piSessionId: string,
    emmaRoot?: string,
  ) => ListResult;
  enterCommand: (options: {
    projectDir: string;
    emmaRoot: string;
    piSessionId: string;
    piSessionFile: string;
    piSessionPersisted: boolean;
    command: string;
    intent: string;
  }) => EntryResult;
  handoffSession: (options: WorkflowOptions & { session?: string; path?: string; content: string }) => { ok: true; paused: boolean; handoff: string; session?: string };
};

const extensionDir = path.dirname(fileURLToPath(import.meta.url));
const emmaRoot = path.resolve(extensionDir, "..");
const commands = helper.commandNames(emmaRoot);

type WorkflowOptions = {
  projectDir: string;
  emmaRoot: string;
  piSessionId: string;
  piSessionFile: string;
  piSessionPersisted: boolean;
};

type EntryResult = {
  ok: true;
  action: "created" | "resumed" | "transitioned" | "complete" | "leave";
  command?: string;
  status: string;
  piSessionId: string;
  sessionId: string;
  sessionDir: string;
  artifact?: string;
  contract?: string;
  method?: string;
  methodPath?: string;
  next: string[];
};

type NextPayload =
  | { follow: string; session: string }
  | { follow: string }
  | { continue: true }
  | { closed: true; reason: "complete" | "leave"; session: string };

type ContinueToolParameters = {
  action: "list" | "adopt";
  session?: string;
};

type ContinueToolExecuteArgs = [
  toolCallId: string,
  params: ContinueToolParameters,
  signal: AbortSignal | undefined,
  onUpdate: ToolUpdate | undefined,
  context: Context,
];

type ResumableSession = {
  sessionId: string;
  timestamp: string;
  date: string;
  title: string;
  goal: string;
  status: string;
  category: "stashed" | "shelved" | "interrupted";
  design: boolean;
  implement: boolean;
  issue: boolean;
  handoff: string;
};

type ListResult = {
  ok: true;
  sessions: ResumableSession[];
  total: number;
  shown: number;
};

type AdoptResult = {
  ok: true;
  action: "adopted";
  sessionId: string;
  sessionDir: string;
  previousSessionId: string;
  stashedPrevious: boolean;
  handoff: string;
  status: string;
  command: string;
  next: string[];
};

type SessionInfo = {
  emmaSessionId: string;
  sessionDir: string;
  status: { status: string } | null;
  command: string;
  contract?: { hookRule: string; paths: { method: string } };
  error?: string;
};

type Context = {
  cwd?: string;
  model?: { provider?: string; id?: string };
  sessionManager?: {
    getSessionId?: () => string | undefined;
    getSessionFile?: () => string | undefined;
    isPersisted?: () => boolean;
  };
  hasUI?: boolean;
  mode?: string;
  isProjectTrusted?: () => boolean;
  ui?: {
    notify?: (message: string, level: "info" | "warning" | "error") => void;
    setStatus?: (key: string, value: string | undefined) => void;
    select?: (title: string, options: string[]) => Promise<string | undefined>;
    custom?: (...args: unknown[]) => Promise<unknown>;
  };
};

type ExtensionEvent = {
  reason?: unknown;
  systemPrompt?: string;
  text?: string;
  streamingBehavior?: "steer" | "followUp";
  [key: string]: unknown;
};

type EmmaToolParameters = {
  c: string;
  p?: string;
};
type AskToolParameters = { p: unknown };
type GateToolParameters = {
  p: string;
  o: Array<[string, string]>;
};

/**
 * English fallbacks for the content-frame label rendered above a `gate` preview,
 * keyed by the active Emma command. The active stage owns what the preview IS
 * (shape: plan, build: report, hunt: findings).
 */
const PREVIEW_LABEL_FALLBACKS: Readonly<Record<string, string>> = {
  shape: "Here is Emma's plan:",
  build: "Here is Emma's report:",
  hunt: "Here is Emma's findings:",
};

/** Resolve the preview label for an Emma command; `undefined` for unknown or non-stage commands. */
export function resolvePreviewLabel(command: string): string | undefined {
  const fallback = PREVIEW_LABEL_FALLBACKS[command];
  return fallback === undefined ? undefined : t(`preview.label.${command}`, fallback);
}

function previewLabelFor(context: Context): string | undefined {
  const info = helper.sessionStatus(projectDir(context), persistentSessionId(context));
  return info.status ? resolvePreviewLabel(info.command || info.status.status) : undefined;
}
type SearchToolParameters = { q: string; root?: string };
type TextToolContent = { type: "text"; text: string };
type AgentToolResult = { content: TextToolContent[]; details?: unknown };
type ToolUpdate = (result: AgentToolResult) => void;
type NextToolExecuteArgs = [
  toolCallId: string,
  params: EmmaToolParameters,
  signal: AbortSignal | undefined,
  onUpdate: ToolUpdate | undefined,
  context: Context,
];
type AskToolExecuteArgs = [
  toolCallId: string,
  params: AskToolParameters,
  signal: AbortSignal | undefined,
  onUpdate: ToolUpdate | undefined,
  context: Context,
];
type GateToolExecuteArgs = [
  toolCallId: string,
  params: GateToolParameters,
  signal: AbortSignal | undefined,
  onUpdate: ToolUpdate | undefined,
  context: Context,
];

type SearchToolExecuteArgs = [
  toolCallId: string,
  params: SearchToolParameters,
  signal: AbortSignal | undefined,
  onUpdate: ToolUpdate | undefined,
  context: Context,
];

type PiExtensionApi = {
  on: (
    event: string,
    handler: (event: ExtensionEvent, context: Context) => unknown,
  ) => void;
  registerTool: (tool: {
    name: string;
    label: string;
    description: string;
    promptSnippet?: string;
    promptGuidelines?: string[];
    parameters: unknown;
    prepareArguments?: (args: unknown) => unknown;
    execute: (...args: any[]) => Promise<AgentToolResult>;
  }) => void;
  registerCommand?: (
    name: string,
    command: {
      description: string;
      handler: (args: string, context: Context) => Promise<void>;
    },
  ) => void;
  sendMessage?: (
    message: {
      customType: string;
      content: string;
      display?: boolean;
      details?: unknown;
    },
    options?: {
      triggerTurn?: boolean;
      deliverAs?: "steer" | "followUp" | "nextTurn";
    },
  ) => void;
  sendUserMessage?: (
    content: string,
    options?: { deliverAs?: "steer" | "followUp" },
  ) => void;
  registerFlag?: (
    name: string,
    flag: { description: string; type: "string" },
  ) => void;
  getFlag?: (name: string) => unknown;
  registerEntryRenderer?: ExtensionAPI["registerEntryRenderer"];
  events: {
    emit: (channel: string, data: unknown) => void;
    on: (
      channel: string,
      handler: (data: unknown) => void,
    ) => () => void;
  };
};

const FAST_CONTEXT_SEARCH_SERVICE_EVENT = "fast-context:search.v1";
const MAX_QUESTIONNAIRE_PAYLOAD = 16 * 1024;
const MAX_SEARCH_QUERY = 8 * 1024;
const ID_PATTERN = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;

type CompactOption = { id: string; l: string; d?: string; p?: string };
type CompactQuestion = {
  id: string;
  q: string;
  h?: string;
  t?: string;
  p?: string;
  m?: boolean;
  o: CompactOption[];
};
type ParsedQuestionnaire = {
  params: QuestionnaireParams;
  questions: CompactQuestion[];
};

function objectValue(value: unknown, label: string): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value))
    throw new Error(`Invalid ${label}`);
  return value as Record<string, unknown>;
}

function nonEmptyString(value: unknown, label: string): string {
  if (typeof value !== "string" || !value.trim())
    throw new Error(`Invalid ${label}`);
  return value.trim();
}

function fastContextToolResult(value: unknown, phase: "result" | "update"): AgentToolResult {
  const result = value as { content?: unknown } | null;
  if (
    !result ||
    typeof result !== "object" ||
    !Array.isArray(result.content) ||
    !result.content.every((block) => {
      if (!block || typeof block !== "object") return false;
      const content = block as { type?: unknown; text?: unknown };
      return content.type === "text" && typeof content.text === "string";
    })
  ) {
    throw new Error(
      `FAST_CONTEXT_INVALID_RESULT: ${phase} must contain a content array of text blocks`,
    );
  }
  return value as AgentToolResult;
}

function compactId(value: unknown, label: string): string {
  const id = nonEmptyString(value, label);
  if (!ID_PATTERN.test(id))
    throw new Error(`Invalid ${label}: ${id}. Use lowercase-kebab-case IDs.`);
  return id;
}

function parseSearchPayload(payload: unknown): SearchToolParameters {
  const value = objectValue(payload, "Emma search payload");
  const unsupported = Object.keys(value).filter((key) => key !== "q" && key !== "root");
  if (unsupported.length > 0)
    throw new Error(`Invalid Emma search payload fields: ${unsupported.join(", ")}`);
  const q = nonEmptyString(value.q, "Emma search query");
  if (q.length > MAX_SEARCH_QUERY)
    throw new Error(`Emma search query must be at most ${MAX_SEARCH_QUERY} characters`);
  const root = value.root === undefined ? undefined : nonEmptyString(value.root, "Emma search root");
  return { q, ...(root ? { root } : {}) };
}

function parseQuestionnairePayload(
  payload: unknown,
  allowQuestionPreview = false,
): ParsedQuestionnaire {
  let decoded: unknown;
  if (typeof payload === "string") {
    if (!payload || payload.length > MAX_QUESTIONNAIRE_PAYLOAD)
      throw new Error(`Emma questionnaire payload must be 1-${MAX_QUESTIONNAIRE_PAYLOAD} characters`);
    try {
      decoded = JSON.parse(payload);
    } catch {
      throw new Error("Invalid Emma questionnaire JSON");
    }
  } else {
    decoded = payload;
    let serialized: string;
    try {
      serialized = JSON.stringify(decoded);
    } catch {
      throw new Error("Invalid Emma questionnaire payload");
    }
    if (!serialized || serialized.length > MAX_QUESTIONNAIRE_PAYLOAD)
      throw new Error(`Emma questionnaire payload must be 1-${MAX_QUESTIONNAIRE_PAYLOAD} characters`);
  }
  const root = objectValue(decoded, "Emma questionnaire payload");
  if (root.v !== 1 || !Array.isArray(root.qs) || root.qs.length < 1 || root.qs.length > 4)
    throw new Error(
      "Invalid Emma questionnaire format. Expected {v:1,qs:[{id,q,o:[[option-id,label,description]]}]}"
    );
  const questionIds = new Set<string>();
  const questions = root.qs.map((rawQuestion, questionIndex) => {
    const raw = objectValue(rawQuestion, `question ${questionIndex + 1}`);
    const id = compactId(raw.id, `question ${questionIndex + 1} id`);
    if (questionIds.has(id)) throw new Error(`Duplicate Emma question id: ${id}`);
    questionIds.add(id);
    if (!Array.isArray(raw.o) || raw.o.length < 1 || raw.o.length > 4)
      throw new Error(`Emma question ${id} requires 1-4 options`);
    const optionIds = new Set<string>();
    const labels = new Set<string>();
    const options = raw.o.map((rawOption, optionIndex) => {
      const option = Array.isArray(rawOption)
        ? { id: rawOption[0], l: rawOption[1], d: rawOption[2], p: rawOption[3] }
        : objectValue(rawOption, `question ${id} option ${optionIndex + 1}`);
      const optionId = compactId(option.id, `question ${id} option id`);
      const label = nonEmptyString(option.l, `question ${id} option label`);
      if (label.length > MAX_LABEL_LENGTH)
        throw new Error(`Emma question ${id} option label must be at most ${MAX_LABEL_LENGTH} characters`);
      if (optionIds.has(optionId) || labels.has(label))
        throw new Error(`Duplicate Emma option in question ${id}: ${optionId}`);
      optionIds.add(optionId);
      labels.add(label);
      const preview = option.p === undefined ? undefined : nonEmptyString(option.p, `question ${id} preview`);
      const description = option.d === undefined
        ? undefined
        : nonEmptyString(option.d, `question ${id} option description`);
      return {
        id: optionId,
        l: label,
        ...(description ? { d: description } : {}),
        ...(preview ? { p: preview } : {}),
      };
    });
    if (raw.m === true && options.some((option) => option.p))
      throw new Error(`Emma question ${id} cannot combine multi-select and preview`);
    if (raw.p !== undefined && !allowQuestionPreview)
      throw new Error("Emma ask does not accept question-level preview; use gate({p,o})");
    const questionPreview = raw.p === undefined ? undefined : nonEmptyString(raw.p, `question ${id} preview`);
    if (raw.m === true && questionPreview !== undefined)
      throw new Error(`Emma question ${id} cannot combine multi-select and preview`);
    const questionTitle = raw.t === undefined ? undefined : nonEmptyString(raw.t, `question ${id} title`);
    if (questionTitle !== undefined && questionTitle.length > MAX_HEADER_LENGTH)
      throw new Error(`Emma question ${id} title must be at most ${MAX_HEADER_LENGTH} characters`);
    const header = raw.h === undefined ? id.slice(0, MAX_HEADER_LENGTH) : nonEmptyString(raw.h, `question ${id} header`);
    if (header.length > MAX_HEADER_LENGTH)
      throw new Error(`Emma question ${id} header must be at most ${MAX_HEADER_LENGTH} characters`);
    return {
      id,
      q: nonEmptyString(raw.q, `question ${id} text`),
      h: header,
      ...(questionTitle ? { t: questionTitle } : {}),
      ...(questionPreview ? { p: questionPreview } : {}),
      m: raw.m === true,
      o: options,
    } satisfies CompactQuestion;
  });
  return {
    questions,
    params: {
      questions: questions.map((question) => ({
        question: question.q,
        header: question.h ?? question.id.slice(0, 16),
        ...(question.t ? { title: question.t } : {}),
        ...(question.p ? { preview: question.p } : {}),
        multiSelect: question.m,
        options: question.o.map((option) => ({
          label: option.l,
          ...(option.d ? { description: option.d } : {}),
          ...(option.p ? { preview: option.p } : {}),
        })),
      })),
    },
  };
}

function parseGatePayload(payload: unknown): ParsedQuestionnaire {
  const value = objectValue(payload, "Emma gate payload");
  const unsupported = Object.keys(value).filter(
    (key) => key !== "p" && key !== "o",
  );
  if (unsupported.length > 0)
    throw new Error(`Invalid Emma gate payload fields: ${unsupported.join(", ")}`);
  if (!Array.isArray(value.o) || value.o.length < 1 || value.o.length > 4)
    throw new Error("Emma gate requires 1-4 actions");
  const options = value.o.map((option, index) => {
    if (!Array.isArray(option) || option.length !== 2)
      throw new Error(`Emma gate action ${index + 1} must be [id,label]`);
    return option;
  });
  return parseQuestionnairePayload(
    {
      v: 1,
      qs: [{
        id: "stage-action",
        q: t("gate.question", "Choose the next step."),
        t: t("gate.title", "Emma · Next step"),
        p: value.p,
        o: options,
      }],
    },
    true,
  );
}

function compactQuestionnaireResult(
  parsed: ParsedQuestionnaire,
  result: QuestionnaireResult,
): string {
  if (result.error)
    return JSON.stringify({ v: 1, a: [], c: true, e: result.error });
  const answers = result.answers.map((answer) => {
    const question = parsed.questions[answer.questionIndex];
    if (!question) throw new Error(`Questionnaire returned invalid index ${answer.questionIndex}`);
    const labels = answer.kind === "multi" ? answer.selected ?? [] : answer.kind === "option" && answer.answer ? [answer.answer] : [];
    const selected = labels.map((label) => {
      const option = question.o.find((candidate) => candidate.l === label);
      if (!option) throw new Error(`Questionnaire returned unknown option label: ${label}`);
      return option.id;
    });
    return {
      q: question.id,
      s: selected,
      ...(answer.kind === "custom" ? { t: answer.answer } : {}),
      ...(answer.notes ? { n: answer.notes } : {}),
    };
  });
  return JSON.stringify({
    v: 1,
    a: answers,
    ...(result.cancelled === true ? { c: true } : {}),
  });
}

function compactGateResult(
  parsed: ParsedQuestionnaire,
  result: QuestionnaireResult,
): string {
  if (result.error)
    return JSON.stringify({ v: 1, c: true, e: result.error });
  const answer = result.answers[0];
  if (!answer)
    return JSON.stringify({ v: 1, ...(result.cancelled ? { c: true } : {}) });
  const question = parsed.questions[answer.questionIndex];
  if (!question) throw new Error(`Questionnaire returned invalid index ${answer.questionIndex}`);
  const selected = answer.kind === "option" && answer.answer
    ? question.o.find((candidate) => candidate.l === answer.answer)
    : undefined;
  if (answer.kind === "option" && answer.answer && !selected)
    throw new Error(`Questionnaire returned unknown option label: ${answer.answer}`);
  return JSON.stringify({
    v: 1,
    ...(selected ? { s: selected.id } : {}),
    ...(answer.kind === "custom" && answer.answer ? { t: answer.answer } : {}),
    ...(answer.notes ? { n: answer.notes } : {}),
    ...(result.cancelled ? { c: true } : {}),
  });
}

function projectDir(context: Context): string {
  return typeof context.cwd === "string" ? context.cwd : process.cwd();
}

function persistentSession(context: Context): { id: string; file: string } | null {
  const manager = context.sessionManager;
  const id = manager?.getSessionId?.() ?? "";
  const file = manager?.getSessionFile?.() ?? "";
  if (!manager || manager.isPersisted?.() !== true || !id || !file) return null;
  return { id, file };
}

function persistentSessionId(context: Context): string {
  return persistentSession(context)?.id ?? "";
}

function workflowOptions(context: Context): WorkflowOptions {
  const session = persistentSession(context);
  if (!session) throw new Error("Emma requires a persistent Pi session");
  return {
    projectDir: projectDir(context),
    emmaRoot,
    piSessionId: session.id,
    piSessionFile: session.file,
    piSessionPersisted: true,
  };
}

function enterEmma(context: Context, command: string, intent: string): EntryResult {
  const options = workflowOptions(context);
  return workflow.enterCommand({
    ...options,
    command,
    intent,
  });
}

function updateStatus(context: Context, info: SessionInfo): void {
  const setStatus = context.ui?.setStatus;
  if (typeof setStatus !== "function") return;
  const value = info.status
    ? `Emma ${info.status.status} · ${info.emmaSessionId}`
    : undefined;
  setStatus("emma", value);
}

export default async function emmaExtension(pi: PiExtensionApi): Promise<void> {
  const localOwner = path.join(extensionDir, "project-local-owner.ts");
  const ownerPath = fs.existsSync(localOwner)
    ? localOwner
    : path.resolve(extensionDir, "../../extensions/project-local-owner.ts");
  const { shouldYieldToProject } = await import(pathToFileURL(ownerPath).href) as typeof import("../../extensions/project-local-owner.ts");
  if (shouldYieldToProject(import.meta.url, "./runtime/extension.ts")) return;
  if (commands.length === 0)
    throw new Error(`Emma has no valid commands under ${emmaRoot}`);

  const activeInteractions = new Map<string, AbortController>();
  // pi-goal managed-run client: build-stage autonomy without any switch.
  // Best-effort by design — every failure path degrades to today's behavior.
  const goalAutonomy = createGoalAutonomy({
    events: pi.events,
    sendUserMessage: (content) => {
      pi.sendUserMessage?.(content);
    },
    sessionStatus: (project, piSessionId) => helper.sessionStatus(project, piSessionId),
  });
  let prewarmTimer: ReturnType<typeof setTimeout> | undefined;

  pi.registerFlag?.("emma-locale", {
    description: "Set the Emma questionnaire locale",
    type: "string",
  });
  const initializeQuestionnaireLocale = () => {
    try {
      initializeLocale(pi.getFlag?.("emma-locale"));
    } catch (error) {
      console.error(error instanceof Error ? error.message : String(error));
    }
  };
  initializeQuestionnaireLocale();
  registerAskEntryRenderer(pi);
  pi.registerCommand?.("emma-language", {
    description: "Change the Emma questionnaire language",
    handler: async (_args, context) => {
      const options = localeOptions();
      const selected = await context.ui?.select?.(
        "Emma questionnaire language",
        options.map((option) => option.label),
      );
      const option = options.find((candidate) => candidate.label === selected);
      if (!option) return;
      const file = saveQuestionnaireConfig({ locale: option.code });
      setLocale(option.code);
      context.ui?.notify?.(`Emma questionnaire language: ${option.label} (${file})`, "info");
    },
  });

  pi.registerCommand?.("emma-continue", {
    description: "List resumable stashed Emma PRD sessions and continue one",
    handler: async () => {
      pi.sendUserMessage?.(
        "加载 continue skill:列出可恢复的暂存 PRD,供我选择一个继续开发",
      );
    },
  });

  async function requestQuestionnaire(
    context: Context,
    params: QuestionnaireParams,
    requestId: string,
    signal?: AbortSignal,
    minimumOptions?: MinimumOptions,
  ): Promise<QuestionnaireResult> {
    const previewLabel = params.questions.some((question) => question.preview)
      ? previewLabelFor(context)
      : undefined;
    return runQuestionnaire({
      pi: pi as unknown as ExtensionAPI,
      context: context as unknown as ExtensionContext,
      params,
      sessionId: persistentSessionId(context),
      requestId,
      minimumOptions,
      signal,
      ...(previewLabel ? { previewLabel } : {}),
    });
  }

  async function withInteraction<T>(
    context: Context,
    action: "ask" | "gate",
    signal: AbortSignal | undefined,
    run: (signal: AbortSignal) => Promise<T>,
  ): Promise<T> {
    const sessionKey = persistentSessionId(context);
    if (!sessionKey) throw new Error(`Emma ${action} requires an active persistent Pi session`);
    if (activeInteractions.has(sessionKey))
      throw new Error("Emma already has an active user interaction");
    const controller = new AbortController();
    const abort = () => controller.abort();
    if (signal?.aborted) controller.abort();
    else signal?.addEventListener("abort", abort, { once: true });
    activeInteractions.set(sessionKey, controller);
    try {
      return await run(controller.signal);
    } finally {
      signal?.removeEventListener("abort", abort);
      activeInteractions.delete(sessionKey);
    }
  }

  async function executeAsk(
    context: Context,
    payload: unknown,
    requestId: string,
    signal?: AbortSignal,
  ): Promise<AgentToolResult> {
    return withInteraction(context, "ask", signal, async (interactionSignal) => {
      const parsed = parseQuestionnairePayload(payload);
      const result = await requestQuestionnaire(
        context,
        parsed.params,
        requestId,
        interactionSignal,
        1,
      );
      return {
        content: [{ type: "text", text: compactQuestionnaireResult(parsed, result) }],
        details: { action: "ask", upstream: result },
      };
    });
  }

  async function executeGate(
    context: Context,
    payload: GateToolParameters,
    requestId: string,
    signal?: AbortSignal,
  ): Promise<AgentToolResult> {
    if (!previewLabelFor(context))
      throw new Error("Emma gate requires an active Shape, Build, or Hunt stage");
    return withInteraction(context, "gate", signal, async (interactionSignal) => {
      const parsed = parseGatePayload(payload);
      const result = await requestQuestionnaire(
        context,
        parsed.params,
        requestId,
        interactionSignal,
        1,
      );
      const compact = compactGateResult(parsed, result);
      return {
        content: [{ type: "text", text: compact }],
        details: { action: "gate", upstream: result },
      };
    });
  }

  async function requestFastContext(
    context: Context,
    payload: SearchToolParameters,
    signal?: AbortSignal,
    onUpdate?: ToolUpdate,
  ): Promise<AgentToolResult> {
    if (context.isProjectTrusted?.() === false)
      throw new Error("FAST_CONTEXT_PROJECT_UNTRUSTED: project trust is required");
    if (signal?.aborted)
      throw new Error("FAST_CONTEXT_CANCELLED: search cancelled");
    const result = await new Promise<unknown>((resolve, reject) => {
      const request = {
        query: payload.q,
        projectRoot: payload.root,
        context,
        signal,
        onUpdate: onUpdate
          ? (update: unknown) => onUpdate(fastContextToolResult(update, "update"))
          : undefined,
        handled: false,
        resolve,
        reject,
      };
      pi.events.emit(FAST_CONTEXT_SEARCH_SERVICE_EVENT, request);
      if (!request.handled)
        reject(new Error("FAST_CONTEXT_UNAVAILABLE: fast-context service is not installed or enabled"));
    });
    return fastContextToolResult(result, "result");
  }

  pi.registerTool({
    name: "ask",
    label: "Ask",
    description:
      "p={v:1,qs:[{id,q,t:title?,m?,o:[[id,label,desc,preview?]]}]};kebab IDs;m multi;no qs[].p (use gate);q/s IDs,t text,c cancel",
    parameters: Type.Object(
      { p: Type.Unknown() },
      { additionalProperties: false },
    ),
    async execute(...args: AskToolExecuteArgs) {
      const [toolCallId, params, signal, , context] = args;
      return executeAsk(context, params.p, toolCallId, signal);
    },
  });

  pi.registerTool({
    name: "gate",
    label: "Gate",
    description:
      "Gate: p Markdown;o [[kebab-id,label]]. Result s/t/n/c/e.",
    parameters: Type.Object(
      {
        p: Type.String({ minLength: 1, maxLength: MAX_QUESTIONNAIRE_PAYLOAD }),
        o: Type.Array(
          Type.Array(
            Type.String({ minLength: 1, maxLength: MAX_LABEL_LENGTH }),
            { minItems: 2, maxItems: 2 },
          ),
          { minItems: 1, maxItems: 4 },
        ),
      },
      { additionalProperties: false },
    ),
    async execute(...args: GateToolExecuteArgs) {
      const [toolCallId, params, signal, , context] = args;
      return executeGate(context, params, toolCallId, signal);
    },
  });

  pi.registerTool({
    name: "search",
    label: "Search",
    description:
      "Search repository code with Fast Context; prefer grep/find.",
    parameters: Type.Object(
      {
        q: Type.String({ minLength: 1, maxLength: MAX_SEARCH_QUERY }),
        root: Type.Optional(Type.String({ minLength: 1 })),
      },
      { additionalProperties: false },
    ),
    async execute(...args: SearchToolExecuteArgs) {
      const [, params, signal, onUpdate, context] = args;
      return requestFastContext(
        context,
        parseSearchPayload(params),
        signal,
        onUpdate,
      );
    },
  });

  pi.registerTool({
    name: "next",
    label: "Next",
    description: `Route or transition Emma. complete closes finished work; leave releases the stage for approved ordinary execution (neither pauses a task). To pause, use the handoff skill and tool instead. No session: only tasks requiring planning or independent diagnosis enter a stage; clear, controlled changes run normally without this call. First match wins: ${helper.noSessionRouteTable()}`,
    parameters: Type.Object(
      {
        c: Type.String({ minLength: 1 }),
        p: Type.Optional(Type.String({ minLength: 1 })),
      },
      { additionalProperties: false },
    ),
    prepareArguments(args: unknown) {
      const raw = objectValue(args, "Emma tool arguments");
      if (Object.keys(raw).some(key => !["c", "p"].includes(key)))
        throw new Error("Unsupported Emma next arguments; use c and p only");
      return raw;
    },
    async execute(...args: NextToolExecuteArgs) {
      const [, params, , , context] = args;
      const project = projectDir(context);
      const piSessionId = persistentSessionId(context);
      const intent = params.p === undefined ? "" : nonEmptyString(params.p, "Emma transition intent");
      const beforeCommand = helper.sessionStatus(project, piSessionId).command;
      const result = enterEmma(context, params.c, intent);
      helper.appendRoutingNext(project, piSessionId, params.c, intent);
      const relativeSessionDir = path
        .relative(project, result.sessionDir)
        .replace(/\\/g, "/");
      const info = result.status === "no_session"
        ? helper.sessionStatus(project, piSessionId)
        : {
            emmaSessionId: result.sessionId,
            sessionDir: result.sessionDir,
            status: { status: result.status },
            command: result.command ?? "",
          };
      updateStatus(context, info);
      let payload: NextPayload;
      if (result.action === "complete" || result.action === "leave") {
        payload = { closed: true, reason: result.action, session: relativeSessionDir };
      } else if (result.action === "resumed") {
        payload = { continue: true };
      } else {
        if (!result.methodPath)
          throw new Error("Emma command method path is unavailable");
        const follow = helper.displayPath(
          project,
          result.methodPath,
        );
        payload = result.action === "created"
          ? { follow, session: relativeSessionDir }
          : { follow };
      }
      // Goal autonomy rides on routing: cancel when the session leaves build,
      // start when it enters build. Never affects the routing result.
      try {
        if (beforeCommand === "build" && result.command !== "build")
          goalAutonomy.cancelBuildGoal(piSessionId, `Emma session left build for ${params.c}`);
        if (result.command === "build")
          goalAutonomy.startBuildGoal({
            piSessionId,
            projectDir: project,
            sessionDir: result.sessionDir,
            methodPath: result.methodPath ?? path.join(emmaRoot, "commands", "build", "METHOD.md"),
            notify: (message, level) => {
              context.ui?.notify?.(message, level);
            },
          });
      } catch {
        // Autonomy is best-effort; routing must never fail here.
      }
      return {
        content: [{ type: "text", text: JSON.stringify(payload) }],
      };
    },
  });

  pi.registerTool({
    name: "handoff",
    label: "Handoff",
    description: "Save the handoff skill's continuation document and pause the matching active Emma task. No stage, gate or new session. Pass the current session directory name when a task is active; omit it for ordinary work. A failed save never pauses the task.",
    parameters: Type.Object({
      content: Type.String({ minLength: 1, maxLength: 100000 }),
      path: Type.Optional(Type.String({ minLength: 1 })),
      session: Type.Optional(Type.String({ minLength: 1 })),
    }, { additionalProperties: false }),
    async execute(_id: string, params: { content: string; path?: string; session?: string }, _signal: AbortSignal | undefined, _update: ToolUpdate | undefined, context: Context) {
      const project = projectDir(context);
      const piSessionId = persistentSessionId(context);
      const before = helper.sessionStatus(project, piSessionId);
      const target = path.resolve(project, params.path || (before.sessionDir ? path.join(before.sessionDir, "handoff.md") : "handoff.md"));
      const result = await withFileMutationQueue(target, async () => workflow.handoffSession({
        projectDir: project, emmaRoot, piSessionId,
        piSessionFile: persistentSession(context)?.file ?? "",
        piSessionPersisted: Boolean(persistentSession(context)),
        ...params,
      }));
      updateStatus(context, helper.sessionStatus(project, piSessionId));
      try {
        if (result.paused && before.command === "build")
          goalAutonomy.cancelBuildGoal(piSessionId, "Emma task paused after handoff");
      } catch { /* Goal integration must not turn a saved handoff into a failure. */ }
      const savedPath = helper.displayPath(project, result.handoff);
      const confirmation = result.paused
        ? `Handoff saved: ${savedPath}. Task paused. To resume, ask to continue the previous task.`
        : `Handoff saved: ${savedPath}. To continue, ask the next agent to read this document.`;
      try {
        if (context.hasUI) context.ui?.notify?.(confirmation, "info");
      } catch { /* A UI failure must not invalidate a successfully saved document. */ }
      return { content: [{ type: "text", text: JSON.stringify({ ...result, handoff: savedPath, confirmation, next: "Briefly tell the user the saved path and how to resume, in their language. Do not ask for another closing decision." }) }], details: undefined };
    },
  });

  pi.registerTool({
    name: "continue",
    label: "Emma Continue",
    description:
      "List resumable stashed Emma PRD sessions, or adopt one into the current conversation.",
    parameters: Type.Object(
      {
        action: Type.Union([Type.Literal("list"), Type.Literal("adopt")]),
        session: Type.Optional(Type.String({ minLength: 1 })),
      },
      { additionalProperties: false },
    ),
    async execute(...args: ContinueToolExecuteArgs) {
      const [, params, , , context] = args;
      if (params.action === "list") {
        const result = workflow.listResumableSessions(
          projectDir(context),
          persistentSessionId(context),
          emmaRoot,
        );
        return {
          content: [{ type: "text", text: JSON.stringify(result) }],
        };
      }
      const beforeStatus = helper.sessionStatus(
        projectDir(context),
        persistentSessionId(context),
      );
      const result = workflow.adoptSession({
        ...workflowOptions(context),
        session: params.session || "",
      });
      updateStatus(context, {
        emmaSessionId: result.sessionId,
        sessionDir: result.sessionDir,
        status: { status: result.status },
        command: result.command,
      });
      // Adopting switches the Emma session identity: cancel the previous
      // build goal (its objective references the old session's artifacts),
      // then start one for the adopted build session if applicable.
      try {
        const piSessionId = persistentSessionId(context);
        if (
          beforeStatus.command === "build" &&
          (result.command !== "build" || result.sessionId !== beforeStatus.emmaSessionId)
        )
          goalAutonomy.cancelBuildGoal(piSessionId, "Emma session switched away from its build session");
        if (result.command === "build")
          goalAutonomy.startBuildGoal({
            piSessionId,
            projectDir: projectDir(context),
            sessionDir: result.sessionDir,
            methodPath: path.join(emmaRoot, "commands", "build", "METHOD.md"),
            notify: (message, level) => {
              context.ui?.notify?.(message, level);
            },
          });
      } catch {
        // Autonomy is best-effort; adoption must never fail here.
      }
      return {
        content: [
          {
            type: "text",
            text: JSON.stringify({
              ...result,
              sessionDir: path
                .relative(projectDir(context), result.sessionDir)
                .replace(/\\/g, "/"),
            }),
          },
        ],
      };
    },
  });

  registerResume(pi as unknown as ExtensionAPI, emmaRoot);

  pi.on("session_start", (event, context) => {
    initializeQuestionnaireLocale();
    if (prewarmTimer) clearTimeout(prewarmTimer);
    prewarmTimer = undefined;
    if (context.hasUI) {
      prewarmTimer = setTimeout(
        () => void prewarmQuestionnaire().catch(() => undefined),
        PREWARM_DELAY_MS,
      );
      prewarmTimer.unref?.();
    }
    const info = helper.handleSessionStart(
      projectDir(context),
      persistentSessionId(context),
      String(event.reason ?? "startup"),
    );
    updateStatus(context, info);
  });

  pi.on("before_agent_start", (event, context) => {
    const piSessionId = persistentSessionId(context);
    const info = helper.sessionStatus(projectDir(context), piSessionId);
    updateStatus(context, info);
    helper.appendRoutingLog(projectDir(context), piSessionId, info);
    return helper.buildBeforeAgentStartResult(
      event.systemPrompt ?? "",
      projectDir(context),
      piSessionId,
      emmaRoot,
      info,
    );
  });

  // Recency-position routing cue: while no Emma session is active, append a
  // visible marker to the last user message of every outgoing request. The
  // marker remains idempotent across repeated context transforms.
  pi.on("context", (event, context) => {
    const project = projectDir(context);
    const piSessionId = persistentSessionId(context);
    const info = helper.sessionStatus(project, piSessionId);
    if (info.status) return undefined;
    const messages =
      event && Array.isArray((event as { messages?: unknown }).messages)
        ? ((event as { messages: unknown[] }).messages as unknown[])
        : null;
    const patched = helper.applyNoSessionMarker(
      messages,
    );
    return patched ? { messages: patched } : undefined;
  });

  // A completed build goal may leave the agent between goal_complete and the
  // handoff gate; inject the handoff nudge only once Pi has settled and only
  // if the session is still in build.
  pi.on("agent_settled", (_event, context) => {
    try {
      goalAutonomy.handleSettled(
        persistentSessionId(context),
        projectDir(context),
      );
    } catch {
      // Best-effort nudge.
    }
  });

  pi.on("session_shutdown", (event, context) => {
    goalAutonomy.dispose();
    if (prewarmTimer) clearTimeout(prewarmTimer);
    prewarmTimer = undefined;
    for (const controller of activeInteractions.values()) controller.abort();
    activeInteractions.clear();
  });

  pi.on("tool_call", (event, context) =>
    helper.guardToolCall(
      event,
      projectDir(context),
      persistentSessionId(context),
      emmaRoot,
    ),
  );
}
