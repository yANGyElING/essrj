import { appendFileSync, mkdirSync } from "node:fs";
import { dirname } from "node:path";
import { randomUUID } from "node:crypto";
import { ManagedError, snapshotKey } from "./control.mjs";

// Enumerable symbols survive SDK auth spreads without entering session JSON.
export const REQUEST = Symbol("tty7-request");

function usageLedgerPath(control) {
    const directory = control?.controlDir ?? control?.directory;
    return directory ? `${directory}/usage.jsonl` : undefined;
}

function recordUsage(control, request, model, message) {
    if (!message || message.role !== "assistant" || message.stopReason === "error" || message.stopReason === "aborted") return;
    const usage = message.usage;
    if (!usage || typeof usage !== "object") return;
    const number = value => Number.isFinite(value) && value > 0 ? Math.floor(value) : 0;
    const input = number(usage.input);
    const output = number(usage.output);
    const cacheRead = number(usage.cacheRead);
    const cacheWrite = number(usage.cacheWrite);
    if (!input && !output && !cacheRead && !cacheWrite) return;
    const cost = usage.cost && Number.isFinite(usage.cost.total) && usage.cost.total > 0
        ? Math.round(usage.cost.total * 1_000_000) : undefined;
    const provider = message.provider || request?.provider || "";
    const providerUuid = provider.startsWith("tty7-") ? provider.slice(5) : provider;
    const path = usageLedgerPath(control);
    if (!path) return;
    try {
        mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
        const now = new Date();
        const localDay = now.getFullYear() * 10000 + (now.getMonth() + 1) * 100 + now.getDate();
        const line = JSON.stringify({
            v: 1,
            id: `${now.getTime()}-${randomUUID()}`,
            timestamp_ms: now.getTime(),
            day: localDay,
            provider_uuid: providerUuid,
            provider,
            model: message.model || request?.id || "",
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: cacheRead,
            cache_write_tokens: cacheWrite,
            ...(cost === undefined ? {} : { cost_micros: cost }),
        });
        appendFileSync(path, `${line}\n`, { mode: 0o600 });
    } catch { /* usage telemetry never breaks a model response */ }
}

export function requestState(control, model, level, effortRevision, snapshot = control.read(model)) {
    return Object.freeze({
        provider: model.provider, id: model.id,
        thinkingKey: JSON.stringify(snapshot.thinking.fields),
        level: snapshot.thinking.clamp(level ?? "off"),
        ...(effortRevision !== undefined ? { effortRevision } : {}),
    });
}

function cap(value, ceiling) {
    if (value === undefined) return ceiling;
    if (!Number.isSafeInteger(value) || value <= 0) throw new ManagedError("invalid-output-budget");
    return Math.min(value, ceiling);
}

function clampPayload(payload, snapshot, outputLimit) {
    if (!payload || typeof payload !== "object" || Array.isArray(payload)) throw new ManagedError("invalid-payload");
    const result = { ...payload, model: snapshot.selection.id };
    for (const key of ["max_tokens", "max_completion_tokens", "max_output_tokens"]) {
        if (result[key] !== undefined) result[key] = cap(result[key], outputLimit);
    }
    const field = snapshot.provider.api === "openai-responses" ? "max_output_tokens"
        : snapshot.provider.api === "anthropic-messages" ? "max_tokens"
        : result.max_completion_tokens !== undefined ? "max_completion_tokens" : "max_tokens";
    result[field] = cap(result[field], outputLimit);
    for (const field of ["thinking_token_budget", "thinking_budget", "thinking_budget_tokens"]) {
        if (result[field] !== undefined) result[field] = cap(result[field], Math.max(1, outputLimit - 1024));
    }
    if (result.thinking?.budget_tokens !== undefined) {
        result.thinking = { ...result.thinking, budget_tokens: Math.min(result.thinking.budget_tokens, Math.max(0, outputLimit - 1024)) };
    }
    delete result.fallbacks;
    if (result.background) throw new ManagedError("deferred-requests-unsupported");
    return result;
}

export function createManagedDispatch({ control, ai, adapters, assertActive = () => {} }) {
    return (ignoredModel, context, options = {}) => {
        let capturedRequest;
        return ai.lazyStream(ignoredModel, async () => {
            assertActive();
            const request = ignoredModel[REQUEST] ?? (!control.managedSession
                ? requestState(control, ignoredModel, options.reasoning) : undefined);
            if (!request || request.provider !== ignoredModel.provider || request.id !== ignoredModel.id) {
                throw new ManagedError("missing-managed-request-snapshot");
            }
            capturedRequest = request;
        // Refresh the captured provider, never redirect A's operation to a newer selection B.
        const snapshot = control.read(ignoredModel);
        const model = snapshot.model;
        if (request.thinkingKey !== JSON.stringify(snapshot.thinking.fields)) {
            throw new ManagedError("thinking-capability-changed-before-send");
        }
        const effective = snapshot.thinking.clamp(options.reasoning ?? "off");
        if (effective !== request.level || effective !== (options.reasoning ?? "off")) {
            throw new ManagedError("thinking-level-changed-before-send");
        }
        const estimate = ai.estimateContextTokens(context).tokens;
        const room = model.contextWindow - estimate - 4096;
        if (room < model.maxTokens) throw new ManagedError("context-budget-exhausted-after-compaction");
        const outputLimit = model.maxTokens;
        const current = () => {
            assertActive();
            const latest = control.read(ignoredModel);
            if (request.effortRevision !== undefined && (control.readEffort()?.revision ?? "") !== request.effortRevision) {
                throw new ManagedError("thinking-command-changed-before-send");
            }
            if (snapshotKey(latest) !== snapshotKey(snapshot)) {
                if (latest.isCurrent) control.ack(latest, "pending");
                throw new ManagedError("configuration-changed-before-send");
            }
            return latest;
        };
        const requestFetch = options.fetch ?? globalThis.fetch;
        const safeOptions = {
            ...options,
            thinkingBudgets: undefined,
            reasoning: effective === "off" ? undefined : effective,
            apiKey: snapshot.provider.apiKey,
            headers: undefined,
            env: undefined,
            transport: "sse",
            maxRetries: 0,
            maxTokens: cap(options.maxTokens, outputLimit),
            onPayload: async (payload, requestModel) => {
                const replacement = await options.onPayload?.(payload, requestModel);
                current();
                return clampPayload(replacement ?? payload, snapshot, outputLimit);
            },
            fetch: (input, init) => {
                // Last synchronous check after asynchronous extension hooks, before HTTP.
                current();
                const headers = new Headers(init?.headers ?? (input instanceof Request ? input.headers : undefined));
                headers.delete("authorization");
                headers.delete("x-api-key");
                if (snapshot.provider.api === "anthropic-messages") headers.set("x-api-key", snapshot.provider.apiKey);
                else headers.set("authorization", `Bearer ${snapshot.provider.apiKey}`);
                return requestFetch(input, { ...init, headers, redirect: "error" });
            },
        };
        current();
        return adapters[model.api].streamSimple(model, context, safeOptions);
        }, {
            onResult: message => recordUsage(control, capturedRequest, ignoredModel, message),
        });
    };
}
