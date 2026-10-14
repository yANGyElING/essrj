import { AsyncLocalStorage } from "node:async_hooks";
import { watch } from "node:fs";
import { Control, ManagedError, createIsolatedSettings, physicalModel, providerId, snapshotKey } from "./control.mjs";

function cap(value, ceiling) {
    if (value === undefined) return ceiling;
    if (!Number.isSafeInteger(value) || value <= 0) throw new ManagedError("invalid-output-budget");
    return Math.min(value, ceiling);
}

function clampPayload(payload, snapshot, outputLimit) {
    if (!payload || typeof payload !== "object" || Array.isArray(payload)) throw new ManagedError("invalid-payload");
    const result = { ...payload, model: snapshot.selection.id };
    // Sampling params and extension payload replacement run before this hard ceiling.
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
    // No server-side provider/model fallbacks or deferred jobs: every new request must pass the gate.
    delete result.fallbacks;
    if (result.background) throw new ManagedError("deferred-requests-unsupported");
    return result;
}

export function createManagedDispatch({ control, ai, adapters, assertActive = () => {} }) {
    return (ignoredModel, context, options = {}) => ai.lazyStream(ignoredModel, async () => {
        assertActive();
        // The UUID/model were selected when this logical operation was created. Refresh
        // that provider's parameters, not the pane's possibly newer selection. In particular,
        // captured summaries/cache warmers must never send A's prompt to provider B.
        const snapshot = control.read(ignoredModel);
        const model = snapshot.model;
        const estimate = ai.estimateContextTokens(context).tokens;
        const room = model.contextWindow - estimate - 4096;
        if (room < model.maxTokens) throw new ManagedError("context-budget-exhausted-after-compaction");
        const outputLimit = model.maxTokens;
        const current = () => {
            assertActive();
            const latest = control.read(ignoredModel);
            if (snapshotKey(latest) !== snapshotKey(snapshot)) {
                if (latest.isCurrent) control.ack(latest, "pending");
                throw new ManagedError("configuration-changed-before-send");
            }
            return latest;
        };
        const requestFetch = options.fetch ?? globalThis.fetch;
        const safeOptions = {
            ...options,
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
                // This is the last synchronous gate before the actual HTTP call, after async
                // extension hooks. An intervening update rejects, never sends stale credentials.
                current();
                const headers = new Headers(init?.headers ?? (input instanceof Request ? input.headers : undefined));
                headers.delete("authorization");
                headers.delete("x-api-key");
                if (snapshot.provider.api === "anthropic-messages") headers.set("x-api-key", snapshot.provider.apiKey);
                else headers.set("authorization", `Bearer ${snapshot.provider.apiKey}`);
                if (snapshot.isCurrent) control.sent(snapshot);
                return requestFetch(input, { ...init, headers, redirect: "error" });
            },
        };
        // Call the concrete builtin API implementation, not ModelRuntime/compat.streamSimple:
        // redispatching by provider here would recurse into this managed provider.
        return adapters[model.api].streamSimple(model, context, safeOptions);
    });
}

export function installCompactionPolicy(settingsManager, getSnapshot) {
    const original = settingsManager.getCompactionSettings.bind(settingsManager);
    settingsManager.getCompactionSettings = (model) => {
        const inherited = original(model);
        let snapshot;
        try { snapshot = getSnapshot(model); }
        catch (error) {
            if (!(error instanceof ManagedError)) throw error;
            // A completed HTTP response must still settle/persist after a disable. Do not
            // start new native compaction while blocked; request/summary gates still reject.
            return { ...inherited, enabled: false };
        }
        if (!snapshot || !model?.provider?.startsWith("tty7-")) return inherited;
        return { ...inherited, reserveTokens: snapshot.budget.reserveTokens };
    };
    // Read policy is independent of the mutable SettingsManager.settings object: setters,
    // save, reload and trust changes cannot discard it. Native enabled/keepRecent survive.
}

export class ManagedSession {
    constructor({ sdk, ai, adapters, control, services }) {
        this.sdk = sdk;
        this.control = control;
        this.control.managedSession = this;
        this.services = services;
        this.providers = new Map();
        this.compactionRecovery = new AsyncLocalStorage();
        this.dispatch = createManagedDispatch({ control, ai, adapters, assertActive: () => this.assertCanSend() });
        this.virtualProvider = "tty7-managed";
        this.virtualSelections = new Map();
        this.virtualTargets = new Map();
        installCompactionPolicy(services.settingsManager, (model) => {
            const current = this.prepare();
            const captured = this.virtualTargets.get(model?.id);
            return captured ? this.control.read(captured) : current;
        });
    }

    assertActive() {
        if (this.disposed || this.control.managedSession !== this) throw new ManagedError("session-disposed");
    }

    assertCanSend() {
        this.assertActive();
        if (this.compactionFailed && !this.compactionRecovery.getStore()?.active) {
            throw new ManagedError("compaction-failed-retry-prompt-or-compact");
        }
    }

    prepare() {
        this.assertActive();
        const snapshot = this.control.read();
        const id = providerId(snapshot.provider.providerUuid);
        let entry = this.providers.get(id);
        if (!entry) {
            entry = { models: new Map() };
            const auth = {
                name: "tty7 managed credential",
                check: async () => ({ source: "tty7" }),
                resolve: async () => ({ auth: { apiKey: "tty7-resolved-at-send" }, source: "tty7" }),
            };
            const provider = {
                id, name: id, auth: { apiKey: auth },
                getModels: () => [...entry.models.values()],
                stream: this.dispatch, streamSimple: this.dispatch,
            };
            this.providers.set(id, entry);
            entry.models.set(snapshot.selection.id, snapshot.model);
            this.services.modelRuntime.registerNativeProvider(provider);
        }
        const previous = entry.models.get(snapshot.selection.id);
        if (previous) {
            Object.assign(previous, snapshot.model);
            snapshot.model = previous;
        } else {
            entry.models.set(snapshot.selection.id, snapshot.model);
        }
        this.snapshot = snapshot;
        const selectionKey = JSON.stringify([snapshot.selection.providerUuid, snapshot.selection.id, snapshot.selection.selectionRevision]);
        let virtualId = this.virtualSelections.get(selectionKey);
        if (!virtualId) {
            virtualId = `pane-${this.control.paneId}-${this.virtualSelections.size + 1}`;
            this.virtualSelections.set(selectionKey, virtualId);
            const captured = { provider: snapshot.model.provider, id: snapshot.model.id };
            this.virtualTargets.set(virtualId, captured);
            this.services.modelRuntime.registerVirtualModel({
                provider: this.virtualProvider, id: virtualId, name: `tty7 pane ${this.control.paneId}`,
                contextWindow: snapshot.model.contextWindow, maxTokens: snapshot.model.maxTokens,
                thinkingLevels: ["off", "minimal", "low", "medium", "high", "xhigh", "max"],
                route: async (request) => {
                    // Native summaries retain the selection captured at their start, including
                    // across outer retries. New agent requests always follow the current pane.
                    const routed = request.reason === "direct" ? this.control.read(captured) : await this.sync();
                    const entry = this.providers.get(routed.model.provider);
                    if (entry) entry.models.set(routed.model.id, routed.model);
                    await this.services.modelRuntime.refresh({ allowNetwork: false });
                    return { model: routed.model, thinkingLevel: request.thinkingLevel };
                },
            });
        }
        this.virtualId = virtualId;
        const virtual = this.selectionModel();
        if (virtual) Object.assign(virtual, { contextWindow: snapshot.model.contextWindow, maxTokens: snapshot.model.maxTokens });
        return snapshot;
    }

    async sync() {
        this.assertActive();
        const snapshot = this.prepare();
        if (this.session) {
            if (this.adoptedKey !== snapshotKey(snapshot)) {
                await this.session.setModel(this.selectionModel(), { persist: false });
                // setModel validates auth asynchronously. Re-read before acknowledging so a late
                // completion cannot confirm an older selection/configuration revision.
                this.assertActive();
                if (snapshotKey(this.control.read()) !== snapshotKey(snapshot)) return this.sync();
            } else {
                // /model can alter Pi's local state. Pane selection remains authoritative.
                if (this.session.model?.provider !== this.virtualProvider || this.session.model?.id !== this.virtualId) {
                    await this.session.setModel(this.selectionModel(), { persist: false });
                }
            }
        }
        this.assertActive();
        this.adoptedKey = snapshotKey(snapshot);
        this.control.ack(snapshot);
        return snapshot;
    }

    selectionModel() {
        return this.services.modelRuntime.getModel(this.virtualProvider, this.virtualId);
    }

    attach(session, { watchControl = true } = {}) {
        this.session = session;
        this.unsubscribeCompaction = session.subscribe?.((event) => {
            if (event.type !== "compaction_end") return;
            if (event.result) this.compactionFailed = false;
            else if (!event.aborted && event.errorMessage) this.compactionFailed = true;
            // Extension cancellation is ownership, not a failed native summary. Never
            // retain raw provider errors (which can contain credentials) in our gate.
        });
        // The selected model stays virtual. Pi's public routing contract resolves it before
        // the physical-model capacity check, including direct summaries and retries.
        const prepareRequest = session.agent.prepareRequest?.bind(session.agent);
        if (!prepareRequest) throw new ManagedError("unsupported-sdk-request-boundary");
        session.agent.prepareRequest = async (...args) => {
            await this.sync();
            return prepareRequest(...args);
        };
        const prompt = session.prompt.bind(session);
        session.prompt = async (...args) => {
            // Only a fresh, explicit idle submission retries the failed operation.
            // Queued/reentrant prompts and native retries must retain the failure latch.
            if (!this.promptActive && session.isIdle) this.compactionFailed = false;
            this.promptActive = (this.promptActive ?? 0) + 1;
            try {
                await this.sync();
                const result = await prompt(...args);
                this.assertCanSend();
                return result;
            } finally {
                this.promptActive--;
            }
        };
        const compact = session.compact.bind(session);
        session.compact = async (...args) => {
            await this.sync();
            // Permit only sends causally inside this explicit recovery call, not cache
            // warmers or other concurrent work. Success events clear the latch; a failed
            // or cancelled recovery leaves it set.
            const recovery = { active: true };
            try { return await this.compactionRecovery.run(recovery, () => compact(...args)); }
            finally { recovery.active = false; }
        };
        const dispose = session.dispose.bind(session);
        session.dispose = () => {
            this.disposed = true;
            this.unsubscribeCompaction?.();
            this.watcher?.close();
            return dispose();
        };
        if (watchControl) {
            // Notification only; correctness always comes from the synchronous boundary reads.
            // No interval or 250ms race. Errors are ACKed by Control, not swallowed as success.
            this.watcher = watch(this.control.controlDir, (_event, file) => {
                if (file !== "providers.json" && file !== `model-${this.control.paneId}`) return;
                this.watchQueue = (this.watchQueue ?? Promise.resolve()).then(() => this.sync()).catch(() => {});
            });
            this.watcher.unref();
        }
    }
}

export function createManagedRuntimeFactory({ sdk, ai, adapters, control, parsed = {}, startupSettings, trust, resourceOptions = {}, watchControl = true, modelRuntimeFactory }) {
    const globalPreferences = new Map();
    const projectPreferences = new Map();
    return async ({ cwd, agentDir, sessionManager, sessionStartEvent, projectTrustContext }) => {
        // Session replacements inherit this process's preferences without ever publishing
        // them to another pane or a shared file. Project preferences remain cwd-scoped.
        if (!projectPreferences.has(cwd)) projectPreferences.set(cwd, new Map());
        const local = {
            has: (scope) => (scope === "global" ? globalPreferences : projectPreferences.get(cwd)).has(scope),
            get: (scope) => (scope === "global" ? globalPreferences : projectPreferences.get(cwd)).get(scope),
            set: (scope, value) => (scope === "global" ? globalPreferences : projectPreferences.get(cwd)).set(scope, value),
        };
        const settingsManager = createIsolatedSettings(sdk, { cwd, agentDir, projectTrusted: false, local });
        let reloadTrustContext;
        const reloadOptions = {
            resolveProjectTrust: ({ extensionsResult }) => trust.resolveProjectTrusted({
                cwd, trustStore: trust.store, trustOverride: parsed.projectTrustOverride,
                defaultProjectTrust: settingsManager.getDefaultProjectTrust(), extensionsResult,
                projectTrustContext: reloadTrustContext ?? projectTrustContext ?? trust.context(cwd),
            }),
        };
        const services = await sdk.createAgentSessionServices({
            cwd, agentDir, settingsManager,
            ...(modelRuntimeFactory ? { modelRuntime: await modelRuntimeFactory({ cwd, agentDir }) } : {}),
            extensionFlagValues: parsed.unknownFlags,
            resourceLoaderOptions: resourceOptions,
            resourceLoaderReloadOptions: reloadOptions,
        });
        // AgentSession.reload() calls ResourceLoader.reload() without options. Compose
        // that public boundary so EVERY load bootstraps personal/explicit extensions
        // with project settings disabled, then resolves current policy/resources again.
        // In particular, an empty project's implicit true is never a cached approval.
        const reloadResources = services.resourceLoader.reload.bind(services.resourceLoader);
        services.resourceLoader.reload = (options) => reloadResources({ ...options, ...reloadOptions });
        const managed = new ManagedSession({ sdk, ai, adapters, control, services });
        managed.prepare();
        const created = await sdk.createAgentSessionFromServices({
            services, sessionManager, sessionStartEvent, model: managed.selectionModel(),
            thinkingLevel: parsed.thinking, tools: parsed.tools, excludeTools: parsed.excludeTools,
            noTools: parsed.noTools ? "all" : parsed.noBuiltinTools,
        });
        const reloadSession = created.session.reload.bind(created.session);
        created.session.reload = async (...args) => {
            // Capture only the public trust UI before Pi invalidates its old runner.
            // TUI reload approvals use the existing TUI, never a second readline UI.
            const context = created.session.extensionRunner.createContext();
            reloadTrustContext = { cwd, mode: context.mode, hasUI: context.hasUI, ui: context.ui };
            try { return await reloadSession(...args); }
            finally { reloadTrustContext = undefined; }
        };
        try {
            managed.attach(created.session, { watchControl });
            await managed.sync();
        } catch (error) {
            created.session.dispose();
            throw error;
        }
        return { ...created, services, diagnostics: services.diagnostics, managed };
    };
}

export { Control, createIsolatedSettings, physicalModel };
