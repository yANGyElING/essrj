import { randomUUID } from "node:crypto";
import { lstatSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { THINKING_LEVELS, publicThinking } from "./thinking.mjs";

export const APIS = ["openai-completions", "openai-responses", "anthropic-messages"];
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export class ManagedError extends Error {
    constructor(code) {
        super(`tty7 managed Pi: ${code}`);
        this.code = code;
    }
}

function requireValue(condition, code) {
    if (!condition) throw new ManagedError(code);
}

function readJson(path) {
    try {
        const text = readFileSync(path, "utf8");
        requireValue(text.length <= 4 * 1024 * 1024, "control-file-too-large");
        return JSON.parse(text);
    } catch (error) {
        if (error instanceof ManagedError) throw error;
        // Never include filesystem content or parser errors (which can contain keys).
        throw new ManagedError("control-file-unavailable-configure-pane-provider-first");
    }
}

function optionalJson(path) {
    try { lstatSync(path); }
    catch (error) {
        if (error.code === "ENOENT") return undefined;
        throw new ManagedError("instance-state-unavailable");
    }
    return readJson(path);
}

function writePrivateJson(path, value, code) {
    const temp = `${path}.${randomUUID()}.tmp`;
    try {
        writeFileSync(temp, JSON.stringify(value), { mode: 0o600, flag: "wx" });
        renameSync(temp, path);
    } catch {
        throw new ManagedError(code);
    } finally {
        rmSync(temp, { force: true });
    }
}

function processAlive(pid) {
    requireValue(Number.isSafeInteger(pid) && pid > 0, "invalid-instance-owner");
    try { process.kill(pid, 0); return true; }
    catch (error) {
        if (error.code === "ESRCH") return false;
        // Permission failures and PID reuse are deliberately conservative: no takeover.
        throw new ManagedError("pane-instance-already-running");
    }
}

// Only ENOENT proves a barrier is absent; every other lstat failure (including
// a directory where a file should be) fails closed.
function refuseBlocked(path, code, fallback) {
    try {
        lstatSync(path);
        throw new ManagedError(code);
    } catch (error) {
        if (error.code !== "ENOENT") {
            throw error instanceof ManagedError ? error : new ManagedError(fallback);
        }
    }
}

export function capacity(provider) {
    const c = provider.contextWindow;
    const o = provider.maxTokens ?? provider.maxOutput;
    requireValue(Number.isSafeInteger(c) && Number.isSafeInteger(o) && o > 0 && c > o + 16384, "invalid-capacity");
    const t = provider.compressionThreshold === "auto" ? c - o - 16384 : provider.compressionThreshold;
    requireValue(Number.isSafeInteger(t) && t > 0 && t <= c - o - 16384, "invalid-threshold");
    return { contextWindow: c, maxTokens: o, threshold: t, reserveTokens: c - t };
}

export function providerId(uuid) {
    return `tty7-${uuid}`;
}

export function physicalModel(provider, id, thinking = { fields: { reasoning: false } }) {
    return {
        id, name: id, provider: providerId(provider.providerUuid), api: provider.api,
        baseUrl: provider.baseUrl, contextWindow: provider.contextWindow, maxTokens: provider.maxTokens ?? provider.maxOutput,
        ...thinking.fields, input: ["text", "image"],
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
        ...(provider.promptCache ? { promptCache: provider.promptCache } : {}),
    };
}

export class Control {
    constructor({ controlDir, paneId, instanceId = randomUUID() }) {
        requireValue((typeof paneId === "string" || Number.isSafeInteger(paneId)) && /^[a-zA-Z0-9_-]{1,128}$/.test(String(paneId)), "invalid-pane");
        this.controlDir = controlDir;
        this.paneId = paneId;
        this.instanceId = instanceId;
        requireValue(typeof instanceId === "string" && /^[a-zA-Z0-9_-]{1,128}$/.test(instanceId), "invalid-instance");
        this.lastAck = undefined;
    }

    path(name) {
        return join(this.controlDir, `${name}-${this.paneId}`);
    }

    withLifecycleLock(action) {
        const path = this.path("instance-guard");
        try { mkdirSync(path, { mode: 0o700 }); }
        catch { throw new ManagedError("pane-instance-lifecycle-busy"); }
        try { return action(); }
        finally { rmSync(path, { recursive: true, force: true }); }
        // A crash inside this synchronous critical section leaves a guard and fails closed,
        // rather than guessing whether an incomplete ownership transaction can be stolen.
    }

    start() {
        requireValue(!this.closed, "instance-closed");
        if (this.started) { this.assertCurrent(); return this; }
        return this.withLifecycleLock(() => {
            const previous = optionalJson(this.path("instance-owner"));
            if (previous) {
                requireValue(previous.v === 3 && String(previous.paneId) === String(this.paneId)
                    && typeof previous.instanceId === "string" && previous.instanceId.length > 0
                    && typeof previous.active === "boolean", "invalid-instance-owner");
                requireValue(!previous.active || !processAlive(previous.pid), "pane-instance-already-running");
            }
            const oldInstance = optionalJson(this.path("instance"));
            requireValue(!oldInstance || (previous && oldInstance.instanceId === previous.instanceId), "instance-owner-mismatch");
            const selection = optionalJson(this.path("model"));
            const bound = selection?.instanceId;
            const selectionInstanceId = bound && previous
                && (bound === previous.instanceId || bound === previous.selectionInstanceId) ? bound : undefined;
            const numericPane = Number(this.paneId);
            const identity = {
                v: 3, paneId: Number.isSafeInteger(numericPane) ? numericPane : this.paneId, instanceId: this.instanceId,
                ...(selectionInstanceId ? { selectionInstanceId } : {}),
            };
            const owner = { ...identity, pid: process.pid, active: true };
            writePrivateJson(this.path("instance-owner"), owner, "instance-owner-write-failed");
            try { writePrivateJson(this.path("instance"), identity, "instance-write-failed"); }
            catch (error) {
                if (previous) writePrivateJson(this.path("instance-owner"), previous, "instance-owner-write-failed");
                else rmSync(this.path("instance-owner"), { force: true });
                throw error;
            }
            // Never rewrite model-PANE: a GUI selection can be concurrently replaced.
            this.selectionInstanceId = selectionInstanceId;
            this.started = true;
            return this;
        });
    }

    assertCurrent() {
        requireValue(!this.closed, "instance-closed");
        if (!this.started) return; // Low-level SDK consumers may manage ownership externally.
        const identity = optionalJson(this.path("instance"));
        const owner = optionalJson(this.path("instance-owner"));
        requireValue(identity?.instanceId === this.instanceId && owner?.instanceId === this.instanceId
            && owner.active === true && owner.pid === process.pid, "instance-not-current");
    }

    close() {
        if (!this.started || this.closed) return;
        this.withLifecycleLock(() => {
            const owner = optionalJson(this.path("instance-owner"));
            if (owner?.instanceId !== this.instanceId || owner.pid !== process.pid) return;
            for (const name of ["ack", "instance"]) {
                const path = this.path(name);
                if (optionalJson(path)?.instanceId === this.instanceId) rmSync(path, { force: true });
            }
            // Retain only public retired identity for safe restart rebinding. No key or URL.
            writePrivateJson(this.path("instance-owner"), { ...owner, active: false }, "instance-owner-write-failed");
        });
        this.closed = true;
    }

    read(target) {
        let selection;
        let shared;
        let provider;
        let isCurrent = true;
        try {
            this.assertCurrent();
            // Pane-local selection publication may fail while the old complete
            // model file remains, so the barrier is checked before every read.
            refuseBlocked(this.path("selection-block"), "selection-pending-sync", "selection-barrier-unavailable");
            selection = readJson(join(this.controlDir, `model-${this.paneId}`));
            refuseBlocked(join(this.controlDir, "providers.block"), "provider-configuration-pending-sync", "provider-barrier-unavailable");
            shared = readJson(join(this.controlDir, "providers.json"));
            requireValue(selection.v === 3 && String(selection.paneId) === String(this.paneId), "invalid-selection");
            requireValue(!selection.instanceId || selection.instanceId === this.instanceId
                || (this.started && selection.instanceId === this.selectionInstanceId), "stale-instance");
            requireValue(typeof selection.selectionRevision === "string" && selection.selectionRevision.length > 0, "invalid-selection-revision");
            requireValue(typeof selection.providerUuid === "string" && UUID.test(selection.providerUuid), "invalid-provider-uuid");
            requireValue(typeof selection.id === "string" && selection.id.trim().length > 0, "invalid-model-id");
            if (target) {
                requireValue(target.provider?.startsWith("tty7-") && UUID.test(target.provider.slice(5)), "invalid-dispatch-provider");
                requireValue(typeof target.id === "string" && target.id.length > 0, "invalid-dispatch-model");
                isCurrent = target.provider === providerId(selection.providerUuid) && target.id === selection.id;
                selection = { ...selection, providerUuid: target.provider.slice(5), id: target.id };
            }
            requireValue(shared.v === 3 && typeof shared.revision === "string" && shared.revision.length > 0 && Array.isArray(shared.providers), "invalid-provider-snapshot");
            const matches = shared.providers.filter((p) => p.providerUuid === selection.providerUuid);
            requireValue(matches.length === 1, matches.length ? "duplicate-provider" : "provider-deleted");
            provider = matches[0];
            requireValue(provider.enabled === true && provider.deleted !== true, "provider-disabled");
            requireValue(provider.provider === providerId(provider.providerUuid), "invalid-provider-identity");
            requireValue(typeof provider.revision === "string" && provider.revision.length > 0, "invalid-provider-revision");
            requireValue(APIS.includes(provider.api), "unsupported-api");
            let url;
            try { url = new URL(provider.baseUrl); } catch { throw new ManagedError("invalid-url"); }
            requireValue(["http:", "https:"].includes(url.protocol) && !url.username && !url.password && !url.search && !url.hash, "invalid-url");
            requireValue(typeof provider.apiKey === "string" && provider.apiKey.trim().length > 0, "missing-api-key");
            const budget = capacity(provider);
            const thinking = this.resolveThinking?.(provider, selection.id) ?? {
                fields: { reasoning: false }, supported: ["off"], source: "auto-unknown", toggleOnly: false, clamp: () => "off",
            };
            // Every enabled provider with the parent's curated model ids: the
            // same line-up the sidebar menu offers, for Pi's own /model picker.
            const catalog = shared.providers.filter((p) => p.enabled === true && p.deleted !== true
                && typeof p.providerUuid === "string" && UUID.test(p.providerUuid));
            return { selection, provider, budget, configRevision: provider.revision, thinking, model: physicalModel(provider, selection.id, thinking), isCurrent, catalog };
        } catch (error) {
            const safe = error instanceof ManagedError ? error : new ManagedError("invalid-control");
            if (isCurrent && !["instance-closed", "instance-not-current"].includes(safe.code)) {
                this.ack({ selection, configRevision: provider?.revision ?? shared?.revision }, "error", safe.code);
            }
            throw safe;
        }
    }

    // Adopt an in-process `/model` pick as this pane's authoritative selection.
    // The same lifecycle guard and barriers as a GUI click serialize the two
    // writers; when a GUI transaction is in flight it wins and the caller is
    // expected to leave Pi's local model state alone until the next boundary.
    selectFromCommand(providerId, id) {
        return this.withLifecycleLock(() => {
            requireValue(this.started && !this.closed, "instance-closed");
            this.assertCurrent();
            requireValue(typeof providerId === "string" && providerId.startsWith("tty7-"), "invalid-dispatch-provider");
            const providerUuid = providerId.slice(5);
            requireValue(UUID.test(providerUuid), "invalid-provider-uuid");
            requireValue(typeof id === "string" && id.trim().length > 0, "invalid-model-id");
            // A GUI selection or provider publication transaction in flight: its
            // commit is authoritative and this pick must not interleave.
            this.refuseSelectionBarriers();
            const shared = readJson(join(this.controlDir, "providers.json"));
            requireValue(shared.v === 3 && Array.isArray(shared.providers), "invalid-provider-snapshot");
            const matches = shared.providers.filter((p) => p.providerUuid === providerUuid);
            requireValue(matches.length === 1 && matches[0].enabled === true && matches[0].deleted !== true, "provider-unavailable");
            const numericPane = Number(this.paneId);
            writePrivateJson(this.path("model"), {
                v: 3,
                paneId: Number.isSafeInteger(numericPane) ? numericPane : this.paneId,
                selectionRevision: randomUUID(),
                providerUuid, id: id.trim(), instanceId: this.instanceId,
                source: "model-command",
            }, "model-command-write-failed");
        });
    }

    refuseSelectionBarriers() {
        refuseBlocked(this.path("selection-block"), "selection-pending-sync", "selection-barrier-unavailable");
        refuseBlocked(join(this.controlDir, "providers.block"), "provider-configuration-pending-sync", "provider-barrier-unavailable");
    }

    ack(snapshot, status = "adopted", error) {
        this.assertCurrent();
        const selection = snapshot?.selection;
        const ack = {
            v: 3, paneId: selection?.paneId ?? this.paneId, instanceId: this.instanceId,
            selectionRevision: selection?.selectionRevision ?? "", configRevision: snapshot?.configRevision ?? "",
            providerUuid: selection?.providerUuid ?? "", id: selection?.id ?? "", status,
            ...(snapshot?.thinking ? { thinking: snapshot.effectiveThinking ?? publicThinking(snapshot) } : {}),
            ...(error ? { error } : {}),
        };
        const content = JSON.stringify(ack);
        if (content === this.lastAck) return;
        writePrivateJson(this.path("ack"), ack, "ack-write-failed");
        this.lastAck = content;
    }

    readEffort({ startup = false } = {}) {
        let raw;
        try { raw = readFileSync(this.path("effort"), "utf8").trim(); }
        catch (error) {
            if (error.code === "ENOENT") return undefined;
            throw new ManagedError("effort-file-unavailable");
        }
        if (startup && THINKING_LEVELS.includes(raw)) return { level: raw, revision: `legacy:${raw}` };
        let command;
        try { command = JSON.parse(raw); } catch { return undefined; }
        if (command?.v !== 3 || String(command.paneId) !== String(this.paneId)
            || typeof command.revision !== "string" || !command.revision.length || command.revision.length > 128
            || !THINKING_LEVELS.includes(command.level)
            || (command.instanceId != null && command.instanceId !== this.instanceId)
            || (!startup && command.instanceId !== this.instanceId)) return undefined;
        return command;
    }
}

// Compare the complete snapshot, not just the model ID or a caller-supplied version.
// The string contains credentials and is used only in memory, never in errors/logs/ACKs.
export function snapshotKey(snapshot) {
    return JSON.stringify([snapshot.selection, snapshot.configRevision, snapshot.provider, snapshot.thinking?.fields]);
}

export function createIsolatedSettings(sdk, { cwd, agentDir, projectTrusted = false, local = new Map() }) {
    const files = { global: join(agentDir, "settings.json"), project: join(cwd, sdk.CONFIG_DIR_NAME, "settings.json") };
    const storage = {
        withLock(scope, fn) {
            let current = local.get(scope);
            if (!local.has(scope)) {
                try { current = readFileSync(files[scope], "utf8"); }
                catch (error) { if (error.code !== "ENOENT") throw error; }
            }
            const next = fn(current);
            if (next !== undefined) local.set(scope, next);
        },
    };
    return sdk.SettingsManager.fromStorage(storage, { projectTrusted });
}
