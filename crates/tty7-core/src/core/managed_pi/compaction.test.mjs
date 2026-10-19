import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { Control, createIsolatedSettings, createManagedRuntimeFactory } from "./runtime.mjs";
import { loadSdk } from "./sdk.mjs";

const sdkPath = process.env.TTY7_TEST_PI_SDK;
const UUID = "11111111-1111-4111-8111-111111111111";
const UUID2 = "22222222-2222-4222-8222-222222222222";
const zeroCost = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 };
function sse(res, model, text) {
    res.writeHead(200, { "content-type": "text/event-stream" });
    for (const data of [
        { choices: [{ index: 0, delta: { content: text }, finish_reason: null }] },
        { choices: [{ index: 0, delta: {}, finish_reason: "stop" }], usage: { prompt_tokens: 100, completion_tokens: 2, total_tokens: 102 } },
    ]) res.write(`data: ${JSON.stringify({ id: "fake", object: "chat.completion.chunk", model, ...data })}\n\n`);
    res.end("data: [DONE]\n\n");
}
async function setup(t, cancel = false) {
    const ownership = { cancel, replace: false };
    const { sdk, ai, adapters } = await loadSdk(sdkPath);
    const dir = mkdtempSync(join(tmpdir(), "tty7-compaction-"));
    const cwd = join(dir, "project"), agentDir = join(dir, "agent"); mkdirSync(cwd); mkdirSync(agentDir);
    writeFileSync(join(agentDir, "settings.json"), JSON.stringify({ retry: { enabled: true, maxRetries: 1, baseDelayMs: 1 }, cacheWarming: "off", compaction: { keepRecentTokens: 100 } }));
    const records = [];
    let handle;
    const server = createServer(async (req, res) => {
        let text = ""; for await (const part of req) text += part;
        const body = JSON.parse(text); records.push({ path: req.url, headers: req.headers, body });
        if (await handle?.(req, res, body)) return;
        sse(res, body.model, "compact summary");
    });
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    t.after(async () => { await new Promise((resolve) => server.close(resolve)); rmSync(dir, { recursive: true, force: true }); });
    const provider = { providerUuid: UUID, provider: `tty7-${UUID}`, revision: "p1", enabled: true, api: "openai-completions", baseUrl: `http://127.0.0.1:${server.address().port}/v1`, apiKey: "fictional-A", contextWindow: 200000, maxTokens: 16000, compressionThreshold: "auto" };
    const providers = [provider, { ...provider, providerUuid: UUID2, provider: `tty7-${UUID2}`, apiKey: "fictional-B" }];
    const selection = { v: 3, paneId: 1, selectionRevision: "s1", providerUuid: UUID, id: "A" };
    let revision = 1;
    const save = () => {
        writeFileSync(join(dir, "providers.json"), JSON.stringify({ v: 3, revision: `c${revision++}`, providers }));
        writeFileSync(join(dir, "model-1"), JSON.stringify(selection));
    }; save();
    const control = new Control({ controlDir: dir, paneId: "1" });
    const settings = createIsolatedSettings(sdk, { cwd, agentDir });
    const events = [];
    const factory = createManagedRuntimeFactory({ sdk, ai, adapters, control, startupSettings: settings, watchControl: false,
        parsed: { noTools: true }, trust: { resolveProjectTrusted: async () => false, context: () => ({ hasUI: false }) },
        resourceOptions: { noExtensions: true, noThemes: true, noContextFiles: true, noSkills: true, noPromptTemplates: true,
            extensionFactories: [(pi) => pi.on("session_before_compact", (event) => {
                events.push({ reason: event.reason, reserve: event.preparation.settings.reserveTokens });
                if (ownership.cancel) return { cancel: true };
                if (ownership.replace) return { compaction: {
                    summary: "extension-owned summary", firstKeptEntryId: event.preparation.firstKeptEntryId,
                    tokensBefore: event.preparation.tokensBefore,
                } };
            })],
        },
        modelRuntimeFactory: () => sdk.ModelRuntime.create({ modelsPath: null, allowModelNetwork: false, credentials: { read: async () => undefined, list: async () => [], modify: async () => {}, delete: async () => {} } }),
    });
    const runtime = await sdk.createAgentSessionRuntime(factory, { cwd, agentDir, sessionManager: sdk.SessionManager.inMemory(cwd) });
    t.after(() => runtime.dispose()); await runtime.session.bindExtensions({});
    const appendHistory = () => {
        for (let i = 0; i < 4; i++) {
            const timestamp = Date.now() - 10000 + i * 2;
            runtime.session.sessionManager.appendMessage({ role: "user", content: [{ type: "text", text: "history ".repeat(1000) }], timestamp });
            runtime.session.sessionManager.appendMessage({ role: "assistant", content: [{ type: "text", text: "answer ".repeat(1000) }], api: provider.api, provider: provider.provider, model: "A", stopReason: "stop", timestamp: timestamp + 1,
                usage: { input: 50000, output: 1, cacheRead: 0, cacheWrite: 0, totalTokens: 50001, cost: zeroCost } });
        }
        runtime.session.refreshContext();
    };
    return { sdk, ai, dir, runtime, control, records, events, provider, providers, selection, save, appendHistory, ownership, handle: (value) => { handle = value; } };
}

test("native auto compaction genuinely triggers at updated absolute threshold and respects plugin cancellation", { skip: !sdkPath }, async (t) => {
    for (const cancel of [false, true]) {
        await t.test(cancel ? "cancel owner" : "native summary", async (t) => {
            const f = await setup(t, cancel);
            f.appendHistory();
            f.provider.compressionThreshold = 30000; f.save();
            await f.runtime.session.prompt("continue");
            assert.ok(f.events.length > 0, "session_before_compact was actually emitted");
            assert.equal(f.events[0].reason, "threshold");
            assert.equal(f.events[0].reserve, 170000);
            const compactions = f.runtime.session.sessionManager.getBranch().filter((entry) => entry.type === "compaction");
            assert.equal(compactions.length > 0, !cancel);
            assert.equal(f.records.length > 1, !cancel);
        });
    }
});

test("native 400 compaction failure sends no ordinary prompt or prewarm; explicit recovery is not permanently locked", { skip: !sdkPath }, async (t) => {
    for (const recovery of ["new prompt", "manual compact", "extension summary"]) {
        await t.test(recovery, async (t) => {
            const f = await setup(t);
            f.appendHistory(); f.provider.compressionThreshold = 30000; f.save();
            const ended = [];
            f.runtime.session.subscribe((event) => { if (event.type === "compaction_end") ended.push(event); });
            f.handle((_req, res) => {
                res.writeHead(400, { "content-type": "application/json" });
                res.end(JSON.stringify({ error: { message: "fictional-summary-failure", type: "invalid_request_error" } }));
                return true;
            });
            const userPrompt = "UNIQUE_USER_PROMPT_MUST_NOT_BE_SENT_AFTER_SUMMARY_FAILURE";
            await assert.rejects(f.runtime.session.prompt(userPrompt), /compaction-failed-retry-prompt-or-compact/);
            assert.ok(ended.some((event) => event.reason === "threshold" && !event.aborted && event.errorMessage));
            assert.ok(f.records.length >= 1, "real native summary reached the local 400 endpoint");
            assert.ok(f.records.every((request) => !JSON.stringify(request.body).includes(userPrompt)), "zero ordinary requests after failed compaction");
            const count = f.records.length;
            const physical = f.runtime.services.modelRuntime.getModel(`tty7-${UUID}`, "A");
            const denied = await f.runtime.services.modelRuntime.streamSimple(physical, { messages: [] }).result();
            assert.match(denied.errorMessage, /compaction-failed-retry-prompt-or-compact/);
            assert.equal(f.records.length, count, "auxiliary sends also stay locked");
            f.handle(undefined);
            if (recovery !== "new prompt") {
                f.ownership.replace = recovery === "extension summary";
                await f.runtime.session.compact();
                assert.ok(ended.at(-1).result, "explicit successful compaction clears the latch");
            }
            await f.runtime.session.prompt("explicit recovery request");
            assert.equal(f.runtime.session.getLastAssistantText(), "compact summary");
            assert.ok(f.records.length > count);
        });
    }
});

test("extension cancellation during a failed-session recovery does not clear its send latch", { skip: !sdkPath }, async (t) => {
    const f = await setup(t);
    f.appendHistory(); f.provider.compressionThreshold = 30000; f.save();
    f.handle((_req, res) => { res.writeHead(400); res.end("fictional-summary-failure"); return true; });
    await assert.rejects(f.runtime.session.prompt("fail first"), /compaction-failed-retry-prompt-or-compact/);
    const count = f.records.length;
    f.ownership.cancel = true;
    await assert.rejects(f.runtime.session.compact(), /Compaction cancelled/);
    const physical = f.runtime.services.modelRuntime.getModel(`tty7-${UUID}`, "A");
    const denied = await f.runtime.services.modelRuntime.streamSimple(physical, { messages: [] }).result();
    assert.match(denied.errorMessage, /compaction-failed-retry-prompt-or-compact/);
    assert.equal(f.records.length, count);
});

test("captured direct summary retry keeps A after pane selects B and re-reads A key; disabled A blocks retry", { skip: !sdkPath }, async (t) => {
    for (const disable of [false, true]) {
        await t.test(disable ? "disable before retry" : "refresh before retry", async (t) => {
            const f = await setup(t);
            f.appendHistory();
            let attempts = 0;
            f.handle((_req, res) => {
                if (attempts++ === 0) {
                    f.selection.providerUuid = UUID2; f.selection.id = "B"; f.selection.selectionRevision = "s2";
                    f.provider.apiKey = "fictional-A-updated"; f.provider.revision = "p2"; f.provider.enabled = !disable; f.save();
                    res.writeHead(503, { "content-type": "application/json" }); res.end(JSON.stringify({ error: { message: "overloaded", type: "api_error" } }));
                    return true;
                }
                return false;
            });
            if (disable) await assert.rejects(f.runtime.session.compact(), /provider-disabled/);
            else await f.runtime.session.compact();
            assert.ok(f.records.length >= 1);
            assert.ok(f.records.every((request) => request.body.model === "A"));
            if (disable) assert.equal(f.records.length, 1);
            else {
                // A split-turn compaction can have a second successful summary request.
                assert.ok(f.records.length >= 2);
                assert.ok(f.records.slice(1).every((request) => request.headers.authorization === "Bearer fictional-A-updated"));
            }
        });
    }
});

test("captured direct summary retains its effort when a newer GUI command arrives during retry", { skip: !sdkPath }, async (t) => {
    const f = await setup(t);
    f.provider.thinkingOverrides = { A: { mode: "custom", profile: "chat", levels: ["off", "low", "high"] } }; f.save();
    writeFileSync(join(f.dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId: f.control.instanceId, revision: "initial-high", level: "high" }));
    f.appendHistory();
    let attempt = 0;
    f.handle((_req, res) => {
        if (attempt++ === 0) {
            writeFileSync(join(f.dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId: f.control.instanceId, revision: "new-pane-effort", level: "low" }));
            res.writeHead(503, { "content-type": "application/json" }); res.end(JSON.stringify({ error: { message: "overloaded", type: "api_error" } }));
            return true;
        }
        return false;
    });
    await f.runtime.session.compact();
    assert.ok(f.records.length >= 2);
    assert.ok(f.records.every(record => record.body.reasoning_effort === "high"));
    await f.runtime.session.prompt("new ordinary prompt follows low");
    assert.equal(f.records.at(-1).body.reasoning_effort, "low");
});

test("ordinary outer retry follows current pane selection, unlike captured summary retry", { skip: !sdkPath }, async (t) => {
    const f = await setup(t);
    let attempt = 0;
    f.handle((_req, res) => {
        if (attempt++ === 0) {
            f.selection.providerUuid = UUID2; f.selection.id = "B"; f.selection.selectionRevision = "s2"; f.save();
            res.writeHead(503, { "content-type": "application/json" }); res.end(JSON.stringify({ error: { message: "overloaded", type: "api_error" } }));
            return true;
        }
        return false;
    });
    await f.runtime.session.prompt("retry normally");
    assert.deepEqual(f.records.map((request) => request.body.model), ["A", "B"]);
    assert.equal(f.records[1].headers.authorization, "Bearer fictional-B");
    assert.equal(f.runtime.session.getLastAssistantText(), "compact summary");
});

test("already-dispatched HTTP completes after disable, next managed request is refused", { skip: !sdkPath }, async (t) => {
    const f = await setup(t);
    let received;
    const requestReceived = new Promise((resolve) => { received = resolve; });
    let release;
    const responseReady = new Promise((resolve) => { release = resolve; });
    f.handle(async (_req, _res) => { received(); await responseReady; return false; });
    const pending = f.runtime.session.prompt("in flight");
    await requestReceived;
    f.provider.enabled = false; f.save(); release();
    await pending;
    assert.equal(f.runtime.session.getLastAssistantText(), "compact summary");
    const count = f.records.length;
    await assert.rejects(f.runtime.session.prompt("next"), /provider-disabled/);
    assert.equal(f.records.length, count);
});

test("captured physical prewarm-style request cannot be retargeted to B; disabled A no send; explicit output clamped", { skip: !sdkPath }, async (t) => {
    const f = await setup(t);
    const physicalA = f.runtime.services.modelRuntime.getModel(`tty7-${UUID}`, "A");
    f.selection.providerUuid = UUID2; f.selection.id = "B"; f.selection.selectionRevision = "s2";
    f.provider.apiKey = "fictional-A-latest"; f.provider.maxTokens = 1200; f.save();
    const result = await f.runtime.services.modelRuntime.streamSimple(physicalA, { messages: [{ role: "user", content: "warm", timestamp: Date.now() }] }, { maxTokens: 999999 }).result();
    assert.equal(result.stopReason, "stop");
    assert.equal(f.records.at(-1).body.model, "A");
    assert.equal(f.records.at(-1).headers.authorization, "Bearer fictional-A-latest");
    assert.equal(f.records.at(-1).body.max_completion_tokens ?? f.records.at(-1).body.max_tokens, 1200);
    f.provider.enabled = false; f.save();
    const count = f.records.length;
    const denied = await f.runtime.services.modelRuntime.streamSimple(physicalA, { messages: [] }).result();
    assert.equal(denied.stopReason, "error"); assert.match(denied.errorMessage, /provider-disabled/);
    assert.equal(f.records.length, count);
    assert.notEqual(JSON.parse(readFileSync(join(f.dir, "ack-1"))).selectionRevision, "s2", "A's auxiliary request cannot confirm B");
});
