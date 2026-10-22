import assert from "node:assert/strict";
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { Control, createManagedRuntimeFactory, createIsolatedSettings } from "./runtime.mjs";
import { loadSdk } from "./sdk.mjs";
import { createSessionManager, resolveProjectTrust } from "./launcher.mjs";

const sdkPath = process.env.TTY7_TEST_PI_SDK;
const UUID = "11111111-1111-4111-8111-111111111111";
const UUID2 = "22222222-2222-4222-8222-222222222222";
const usage = { prompt_tokens: 100, completion_tokens: 2, total_tokens: 102 };
function send(res, event, data) { res.write(`${event ? `event: ${event}\n` : ""}data: ${JSON.stringify(data)}\n\n`); }
function respond(res, path, model, tool = false) {
    res.writeHead(200, { "content-type": "text/event-stream" });
    if (path.endsWith("/chat/completions")) {
        send(res, "", { id: "test", object: "chat.completion.chunk", model, choices: [{ index: 0, delta: tool ? { tool_calls: [{ index: 0, id: "call_1", type: "function", function: { name: "boundary", arguments: "{}" } }] } : { content: "ok" }, finish_reason: null }] });
        send(res, "", { id: "test", object: "chat.completion.chunk", model, choices: [{ index: 0, delta: {}, finish_reason: tool ? "tool_calls" : "stop" }], usage });
        res.end("data: [DONE]\n\n");
    } else if (path.endsWith("/responses")) {
        const response = { id: "resp_test", object: "response", model, status: "completed", output: [{ type: "message", id: "msg_test", role: "assistant", status: "completed", content: [{ type: "output_text", text: "ok", annotations: [] }] }], usage: { input_tokens: 100, output_tokens: 2, total_tokens: 102 } };
        send(res, "response.created", { type: "response.created", response: { ...response, status: "in_progress", output: [] } });
        send(res, "response.output_item.added", { type: "response.output_item.added", output_index: 0, item: { ...response.output[0], content: [] } });
        send(res, "response.content_part.added", { type: "response.content_part.added", item_id: "msg_test", output_index: 0, content_index: 0, part: { type: "output_text", text: "", annotations: [] } });
        send(res, "response.output_text.delta", { type: "response.output_text.delta", item_id: "msg_test", output_index: 0, content_index: 0, delta: "ok" });
        send(res, "response.output_item.done", { type: "response.output_item.done", output_index: 0, item: response.output[0] });
        send(res, "response.completed", { type: "response.completed", response });
        res.end();
    } else {
        send(res, "message_start", { type: "message_start", message: { id: "msg_test", type: "message", role: "assistant", model, content: [], usage: { input_tokens: 100, output_tokens: 0 } } });
        send(res, "content_block_start", { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } });
        send(res, "content_block_delta", { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "ok" } });
        send(res, "content_block_stop", { type: "content_block_stop", index: 0 });
        send(res, "message_delta", { type: "message_delta", delta: { stop_reason: "end_turn", stop_sequence: null }, usage: { output_tokens: 2 } });
        send(res, "message_stop", { type: "message_stop" });
        res.end();
    }
}

async function fixture(t, options = {}) {
    const loaded = await loadSdk(sdkPath);
    const dir = mkdtempSync(join(tmpdir(), "tty7-managed-real-"));
    const cwd = join(dir, "project");
    const agentDir = join(dir, "agent");
    mkdirSync(cwd); mkdirSync(agentDir);
    writeFileSync(join(agentDir, "settings.json"), JSON.stringify({ theme: "dark", retry: { enabled: false }, cacheWarming: "off", compaction: { keepRecentTokens: 100 } }));
    const records = [];
    let nextTool = false;
    let onRequest;
    const server = createServer(async (req, res) => {
        let text = ""; for await (const chunk of req) text += chunk;
        const body = JSON.parse(text);
        records.push({ path: req.url, headers: req.headers, body });
        const handled = await onRequest?.(req, res, body);
        if (handled) return;
        const tool = nextTool; nextTool = false;
        respond(res, req.url, body.model, tool);
    });
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const controls = [];
    t.after(async () => {
        await new Promise((resolve) => server.close(resolve));
        for (const control of controls) control.close();
        rmSync(dir, { recursive: true, force: true });
    });
    const provider = { providerUuid: UUID, provider: `tty7-${UUID}`, enabled: true, revision: "p1", api: "openai-completions", baseUrl: `http://127.0.0.1:${server.address().port}/v1`, apiKey: "fictional-key", contextWindow: 200000, maxOutput: 16000, compressionThreshold: "auto" };
    const selection = { v: 3, paneId: 1, providerUuid: UUID, id: "first", selectionRevision: "s1" };
    const providers = [provider];
    const save = (revision = "c1", pane = 1, selected = selection) => {
        writeFileSync(join(dir, "providers.json"), JSON.stringify({ v: 3, revision, providers }));
        writeFileSync(join(dir, `model-${pane}`), JSON.stringify(selected));
    };
    options.configure?.({ provider, providers, selection, dir, save });
    save();
    const control = new Control({ controlDir: dir, paneId: "1", instanceId: "integration" });
    control.start();
    controls.push(control);
    const { sdk, ai, adapters } = loaded;
    const startupSettings = createIsolatedSettings(sdk, { cwd, agentDir });
    const factory = createManagedRuntimeFactory({ sdk, ai, adapters, control, startupSettings, watchControl: false,
        parsed: { noTools: true, ...options.parsed },
        trust: { resolveProjectTrusted: async () => false, context: () => ({ hasUI: false }) },
        resourceOptions: { noExtensions: true, noSkills: true, noPromptTemplates: true, noThemes: true, noContextFiles: true },
        modelRuntimeFactory: () => sdk.ModelRuntime.create({ modelsPath: null, allowModelNetwork: false, credentials: { read: async () => undefined, list: async () => [], modify: async () => { throw new Error("test unexpected credential write"); }, delete: async () => {} } }),
    });
    const runtime = await sdk.createAgentSessionRuntime(factory, { cwd, agentDir, sessionManager: sdk.SessionManager.inMemory(cwd) });
    t.after(() => runtime.dispose());
    await runtime.session.bindExtensions({});
    runtime.setRebindSession((session) => session.bindExtensions({}));
    return { ...loaded, dir, cwd, agentDir, provider, providers, selection, save, control, controls, records, factory, runtime, tool: () => { nextTool = true; }, onRequest: (handler) => { onRequest = handler; } };
}

test("real SDK thinking profiles reach HTTP, Off mapping, complete supported levels and safe ACK", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    const cases = [
        ["openai-responses", "responses", body => body.reasoning?.effort, "high", "none"],
        ["openai-completions", "chat", body => body.reasoning_effort, "high", "none"],
        ["openai-completions", "open_router", body => body.reasoning?.effort, "high", "none"],
        ["openai-completions", "zai", body => body.thinking?.type, "enabled", "disabled"],
        ["openai-completions", "qwen", body => body.enable_thinking, true, false],
        ["openai-completions", "deep_seek", body => body.thinking?.type, "enabled", "disabled"],
        ["anthropic-messages", "anthropic_budget", body => body.thinking?.type, "enabled", "disabled"],
        ["anthropic-messages", "anthropic_adaptive", body => body.thinking?.type, "adaptive", "disabled"],
    ];
    let revision = 0;
    for (const [api, profile, wire, on, off] of cases) {
        f.provider.api = api;
        f.provider.revision = `thinking-${revision++}`;
        const toggle = ["zai", "qwen", "deep_seek"].includes(profile);
        const levels = toggle ? ["off", "high"] : ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
        f.provider.thinkingOverrides = { first: { mode: "custom", profile, levels } }; f.save();
        for (const level of ["high", "off"]) {
            const command = { v: 3, paneId: 1, instanceId: f.control.instanceId, revision: `command-${revision++}`, level };
            writeFileSync(join(f.dir, "effort-1"), JSON.stringify(command));
            await f.runtime.session.prompt(`Say ok at ${profile} ${level}`);
            assert.equal(wire(f.records.at(-1).body), level === "high" ? on : off, profile);
            const ack = JSON.parse(readFileSync(join(f.dir, "ack-1")));
            assert.deepEqual(ack.thinking.supported, levels);
            assert.equal(ack.thinking.effective, level);
            assert.equal(ack.thinking.requested, level);
            assert.equal(ack.thinking.commandRevision, command.revision);
            assert.equal(ack.thinking.toggleOnly, toggle);
            assert.equal(ack.thinking.source, "custom");
            assert.doesNotMatch(JSON.stringify(ack), /fictional-key|127\.0\.0\.1/);
            if (profile === "anthropic_budget" && level === "high") assert.ok(f.records.at(-1).body.thinking.budget_tokens <= f.provider.maxOutput - 1024);
        }
        if (profile === "anthropic_adaptive") {
            for (const level of ["xhigh", "max"]) {
                writeFileSync(join(f.dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId: f.control.instanceId, revision: `adaptive-${level}`, level }));
                await f.runtime.session.prompt(`Adaptive ${level}`);
                assert.equal(f.records.at(-1).body.output_config.effort, level);
            }
        }
    }
    f.provider.api = "openai-responses"; f.selection.id = "gpt-5"; f.selection.selectionRevision = "template";
    f.provider.thinkingOverrides = { "gpt-5": { mode: "template", provider: "openai", model: "gpt-5", api: "open_ai_responses" } }; f.save();
    writeFileSync(join(f.dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId: f.control.instanceId, revision: "clamp-off", level: "off" }));
    await f.runtime.session.prompt("Template clamp");
    assert.equal(f.records.at(-1).body.reasoning.effort, "minimal");
    assert.equal(JSON.parse(readFileSync(join(f.dir, "ack-1"))).thinking.effective, "minimal");
});

test("real SDK managed Anthropic budget ignores personal thinkingBudgets", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    f.provider.api = "anthropic-messages";
    f.provider.thinkingOverrides = { first: { mode: "custom", profile: "anthropic_budget", levels: ["off", "low", "high"] } };
    f.provider.revision = "fixed-budget"; f.save();
    writeFileSync(join(f.dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId: f.control.instanceId, revision: "budget-low", level: "low" }));
    await f.runtime.session.prompt("Default budget");
    assert.equal(f.records.at(-1).body.thinking.budget_tokens, 2048);
    const model = await f.runtime.services.modelRuntime.resolveModel(f.runtime.session.model, [], { thinkingLevel: "low", reason: "direct" });
    await f.runtime.services.modelRuntime.streamSimple(model.model, { messages: [] }, {
        reasoning: "low", thinkingBudgets: { low: 3333 },
    }).result();
    assert.equal(f.records.at(-1).body.thinking.budget_tokens, 2048);
});

test("real SDK catalog Auto/Disabled and explicit max maps change actual HTTP, not just session state", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    const choose = async (id, level, declaration) => {
        f.selection.id = id; f.selection.selectionRevision = `select-${id}-${level}`;
        f.provider.api = "openai-responses"; f.provider.builtin = "openai";
        f.provider.thinkingOverrides = declaration ? { [id]: declaration } : {}; f.save();
        writeFileSync(join(f.dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId: f.control.instanceId, revision: `effort-${id}-${level}-${declaration?.mode}`, level }));
        await f.runtime.session.prompt("Say ok"); return f.records.at(-1).body;
    };
    assert.equal((await choose("gpt-5", "high")).reasoning.effort, "high");
    assert.equal((await choose("unknown-model", "high")).reasoning, undefined);
    assert.equal((await choose("gpt-5", "high", { mode: "disabled" })).reasoning, undefined);
    for (const level of ["xhigh", "max"]) {
        assert.equal((await choose("relay", level, { mode: "custom", profile: "responses", levels: ["off", "high", "xhigh", "max"] })).reasoning.effort, level);
    }
    f.provider.thinkingOverrides = { relay: { mode: "custom", profile: "chat", levels: ["off", "high"] } }; f.save();
    const count = f.records.length;
    await assert.rejects(f.runtime.session.prompt("invalid declaration"), /invalid-thinking-declaration/);
    assert.equal(f.records.length, count);
});

test("real SDK no-control Auto is Off-only and Baseten boolean template publishes toggle-only with real HTTP", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    for (const id of ["workers-ai/@cf/google/gemma-4-26b-a4b-it", "workers-ai/@cf/moonshotai/kimi-k2.7-code"]) {
        f.selection.id = id; f.selection.selectionRevision = id; f.save();
        writeFileSync(join(f.dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId: f.control.instanceId, revision: id, level: "high" }));
        await f.runtime.session.prompt("No-control Auto");
        const ack = JSON.parse(readFileSync(join(f.dir, "ack-1")));
        assert.equal(ack.thinking.source, "auto-catalog");
        assert.deepEqual(ack.thinking.supported, ["off"]);
        assert.equal(ack.thinking.requested, "high");
        assert.equal(ack.thinking.effective, "off");
        for (const key of ["reasoning_effort", "reasoning", "thinking", "enable_thinking", "chat_template_args", "chat_template_kwargs"]) assert.equal(f.records.at(-1).body[key], undefined);
    }
    // The Baseten boolean template model is picked from the installed SDK's
    // live catalog; Pi retires and renames catalog entries between releases.
    const baseten = Object.values(f.ai.thinkingCatalog.baseten ?? {});
    const template = baseten.find(model => model.compat?.chatTemplateArgs?.enable_thinking
        && model.thinkingLevelMap);
    assert.ok(template, "the installed SDK catalog has no Baseten boolean template model");
    f.selection.id = "relay"; f.selection.selectionRevision = "baseten";
    f.provider.thinkingOverrides = { relay: { mode: "template", provider: "baseten", model: template.id, api: "open_ai_chat" } }; f.save();
    // A catalog entry that also supports reasoning effort exposes more levels
    // than the pure boolean toggle; both shapes keep the boolean on the wire.
    const effort = template.compat?.supportsReasoningEffort === true;
    for (const level of ["high", "off"]) {
        writeFileSync(join(f.dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId: f.control.instanceId, revision: `baseten-${level}`, level }));
        await f.runtime.session.prompt("Boolean template");
        assert.deepEqual(f.records.at(-1).body.chat_template_args, { enable_thinking: level === "high" });
        const ack = JSON.parse(readFileSync(join(f.dir, "ack-1")));
        assert.deepEqual(ack.thinking.supported, effort ? ["off", "high", "max"] : ["off", "high"]);
        assert.equal(ack.thinking.toggleOnly, !effort);
        assert.equal(ack.thinking.effective, level);
    }
});

test("real SDK async payload boundary rejects capability and effort drift with zero HTTP", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t, { configure: ({ provider }) => {
        provider.thinkingOverrides = { first: { mode: "custom", profile: "chat", levels: ["off", "high"] } };
    } });
    const context = { messages: [{ role: "user", content: "boundary", timestamp: Date.now() }] };
    const models = f.runtime.services.modelRuntime;
    writeFileSync(join(f.dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId: f.control.instanceId, revision: "old", level: "high" }));
    // SDK 1.2.0 replaces the router's model with a catalog target. Exercise that
    // real lookup, auth preparation, streamSimple and async extension boundary.
    const resolved = await models.resolveModel(f.runtime.session.model, context.messages, { reason: "user", thinkingLevel: "high" });
    assert.notEqual(resolved.model, models.getModel(resolved.model.provider, resolved.model.id));
    assert.equal(resolved.model.__thinkingKey, undefined);
    const result = await models.streamSimple(resolved.model, context, { reasoning: resolved.thinkingLevel, onPayload: async () => {
        writeFileSync(join(f.dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId: f.control.instanceId, revision: "new", level: "off" }));
    } }).result();
    assert.equal(result.stopReason, "error"); assert.match(result.errorMessage, /thinking-command-changed-before-send/);
    assert.equal(f.records.length, 0);
    rmSync(join(f.dir, "effort-1"));
    const next = await models.resolveModel(f.runtime.session.model, context.messages, { reason: "user", thinkingLevel: "high" });
    const changed = await models.streamSimple(next.model, context, { reasoning: next.thinkingLevel, onPayload: async () => {
        f.provider.thinkingOverrides.first = { mode: "disabled" }; f.save();
    } }).result();
    assert.equal(changed.stopReason, "error"); assert.match(changed.errorMessage, /configuration-changed-before-send/);
    assert.equal(f.records.length, 0);
});

test("real SDK routed snapshots isolate concurrent agent and captured summary thinking", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t, { configure: ({ provider }) => {
        provider.thinkingOverrides = { first: { mode: "custom", profile: "chat", levels: ["off", "high"] } };
    } });
    const models = f.runtime.services.modelRuntime;
    const context = { messages: [{ role: "user", content: "captured", timestamp: 1 }] };
    const command = (revision, level) => writeFileSync(join(f.dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId: f.control.instanceId, revision, level }));
    command("high", "high");
    const agent = await models.resolveModel(f.runtime.session.model, context.messages, { reason: "user", thinkingLevel: "off" });
    const summary = await models.resolveModel(f.runtime.session.model, context.messages, { reason: "direct", thinkingLevel: "high" });
    let release;
    let entered;
    const blocked = new Promise(resolve => { release = resolve; });
    const ready = new Promise(resolve => { entered = resolve; });
    const stale = models.streamSimple(agent.model, context, { reasoning: agent.thinkingLevel, onPayload: async () => { entered(); await blocked; } }).result();
    await ready;
    command("off", "off");
    const current = await models.resolveModel(f.runtime.session.model, context.messages, { reason: "user", thinkingLevel: "high" });
    assert.equal(current.thinkingLevel, "off");
    // Captured summaries retain their own level; neither routing nor dispatch
    // reads the latest pane preference into their options/envelope.
    const captured = await models.streamSimple(summary.model, context, { reasoning: summary.thinkingLevel }).result();
    assert.equal(captured.stopReason, "stop");
    assert.equal(f.records.at(-1).body.reasoning_effort, "high");
    release();
    const rejected = await stale;
    assert.equal(rejected.stopReason, "error");
    assert.match(rejected.errorMessage, /thinking-command-changed-before-send/);
    assert.equal(f.records.length, 1);
    const sent = await models.streamSimple(current.model, context, { reasoning: current.thinkingLevel }).result();
    assert.equal(sent.stopReason, "stop");
    assert.equal(f.records.at(-1).body.reasoning_effort, "none");
    assert.equal(f.records.length, 2);
});

test("real SDK connection refusal, 401, stream truncation and cancellation retain SDK error semantics without sent files", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    writeFileSync(join(f.dir, "sent-1"), "historical broken receipt");
    for (const mode of ["401", "truncated", "refused", "cancelled"]) {
        f.onRequest((_req, res) => {
            if (mode === "401") { res.writeHead(401, { "content-type": "application/json" }); res.end(JSON.stringify({ error: { message: "fictional unauthorized", type: "authentication_error" } })); }
            else if (mode === "truncated") { res.writeHead(200, { "content-type": "text/event-stream" }); res.flushHeaders(); res.destroy(); }
            else if (mode === "cancelled") { res.writeHead(200, { "content-type": "text/event-stream" }); res.flushHeaders(); setTimeout(() => f.runtime.session.abort(), 10); }
            return true;
        });
        const original = f.provider.baseUrl;
        if (mode === "refused") { f.provider.baseUrl = "http://127.0.0.1:1/v1"; f.provider.revision = "refused"; f.save(); }
        await f.runtime.session.prompt(`Fail ${mode}`);
        const last = f.runtime.session.messages.filter(message => message.role === "assistant").at(-1);
        assert.ok(["error", "aborted"].includes(last.stopReason), `${mode}: ${last.stopReason}`);
        if (mode === "401") assert.match(last.errorMessage, /401|unauthorized/);
        assert.equal(readFileSync(join(f.dir, "sent-1"), "utf8"), "historical broken receipt");
        assert.doesNotMatch(readFileSync(join(f.dir, "ack-1"), "utf8"), /fictional-key|unauthorized/);
        f.provider.baseUrl = original; f.provider.revision = `restore-${mode}`; f.save();
    }
});

for (const startup of ["legacy", "json-null", "json-absent"]) {
    test(`real SDK pane startup ${startup} applies before the first HTTP request without CLI override`, { skip: !sdkPath }, async (t) => {
        const f = await fixture(t, { configure: ({ provider, dir }) => {
            provider.thinkingOverrides = { first: { mode: "custom", profile: "chat", levels: ["off", "low", "high"] } };
            const value = startup === "legacy" ? "low" : JSON.stringify({ v: 3, paneId: 1, revision: "pane-startup", level: "low", ...(startup === "json-null" ? { instanceId: null } : {}) });
            writeFileSync(join(dir, "effort-1"), value);
        } });
        await f.runtime.session.prompt("first request uses pane preference");
        assert.equal(f.records.at(-1).body.reasoning_effort, "low");
        assert.equal(JSON.parse(readFileSync(join(f.dir, "ack-1"))).thinking.effective, "low");
    });
}

test("real SDK startup CLI precedence, setter retry, same-value revisions, reload/replacement and old-instance isolation", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t, { parsed: { thinking: "high" }, configure: ({ provider, dir }) => {
        provider.thinkingOverrides = { first: { mode: "custom", profile: "chat", levels: ["off", "low", "high", "max"] } };
        writeFileSync(join(dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId: null, revision: "startup", level: "low" }));
    } });
    await f.runtime.session.prompt("CLI wins"); assert.equal(f.records.at(-1).body.reasoning_effort, "high");
    const command = (revision, level, instanceId = f.control.instanceId) => writeFileSync(join(f.dir, "effort-1"), JSON.stringify({ v: 3, paneId: 1, instanceId, revision, level }));
    const setter = f.runtime.session.setThinkingLevel.bind(f.runtime.session);
    let fail = true;
    f.runtime.session.setThinkingLevel = (...args) => { if (fail) { fail = false; throw new Error("temporary setter failure"); } return setter(...args); };
    command("retry", "max");
    const count = f.records.length;
    await assert.rejects(f.runtime.session.prompt("first setter fails"), /temporary setter failure/);
    assert.equal(f.records.length, count);
    await f.runtime.session.prompt("retry works"); assert.equal(f.records.at(-1).body.reasoning_effort, "max");
    command("same-value-new-revision", "max"); await f.runtime.session.prompt("same value");
    assert.equal(JSON.parse(readFileSync(join(f.dir, "ack-1"))).thinking.commandRevision, "same-value-new-revision");
    command("old-instance", "off", "retired-instance"); await f.runtime.session.prompt("ignore stale");
    assert.equal(f.records.at(-1).body.reasoning_effort, "max");
    command("unbound-live", "off", null); await f.runtime.session.reload(); await f.runtime.newSession();
    await f.runtime.session.prompt("do not replay startup"); assert.equal(f.records.at(-1).body.reasoning_effort, "max");
    command("new-gui", "low"); await f.runtime.session.prompt("GUI overrides CLI"); assert.equal(f.records.at(-1).body.reasoning_effort, "low");
});

test("real SDK restart keeps pane selection and ignores unrelated provider updates during payload hooks", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    f.selection.instanceId = f.control.instanceId; f.save();
    const selectionBefore = readFileSync(join(f.dir, "model-1"), "utf8");
    f.runtime.dispose(); f.control.close();
    const replacement = new Control({ controlDir: f.dir, paneId: 1 }).start();
    f.controls.push(replacement);
    assert.equal(JSON.parse(readFileSync(join(f.dir, "instance-1"))).selectionInstanceId, f.control.instanceId);
    assert.equal(readFileSync(join(f.dir, "model-1"), "utf8"), selectionBefore);
    const factory = createManagedRuntimeFactory({ sdk: f.sdk, ai: f.ai, adapters: f.adapters, control: replacement,
        startupSettings: createIsolatedSettings(f.sdk, { cwd: f.cwd, agentDir: f.agentDir }), watchControl: false, parsed: { noTools: true },
        trust: { resolveProjectTrusted: async () => false, context: () => ({ hasUI: false }) },
        resourceOptions: { noExtensions: true, noThemes: true, noContextFiles: true, noSkills: true, noPromptTemplates: true,
            extensionFactories: [(pi) => pi.on("before_provider_request", () => {
                f.providers[1].revision = "other-p2"; f.save("unrelated-config-change");
            })],
        },
        modelRuntimeFactory: () => f.sdk.ModelRuntime.create({ modelsPath: null, allowModelNetwork: false, credentials: { read: async () => undefined, list: async () => [], modify: async () => {}, delete: async () => {} } }),
    });
    f.providers.push({ ...f.provider, providerUuid: UUID2, provider: `tty7-${UUID2}`, revision: "other-p1" }); f.save();
    const runtime = await f.sdk.createAgentSessionRuntime(factory, { cwd: f.cwd, agentDir: f.agentDir, sessionManager: f.sdk.SessionManager.inMemory(f.cwd) });
    t.after(() => runtime.dispose()); await runtime.session.bindExtensions({});
    assert.equal(existsSync(join(f.dir, "sent-1")), false);
    await runtime.session.prompt("Say ok");
    assert.equal(f.records.length, 1);
    assert.equal(runtime.session.getLastAssistantText(), "ok");
    assert.equal(f.providers[1].revision, "other-p2");
    assert.equal(existsSync(join(f.dir, "sent-1")), false);
    assert.equal(readFileSync(join(f.dir, "model-1"), "utf8"), selectionBefore);
});

test("real SDK three HTTP protocols, same-ID connection/key/output updates, disabled/deleted sends nothing", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    for (const [index, api] of ["openai-completions", "openai-responses", "anthropic-messages"].entries()) {
        f.provider.api = api; f.provider.apiKey = `fictional-${api}`; f.provider.maxOutput = 1234 + index; f.provider.revision = `p${index + 2}`;
        f.provider.baseUrl = f.provider.baseUrl.replace(/\/v1.*$/, `/v1/revision-${index}`);
        f.provider.contextWindow = 200000 + index * 100000;
        f.save(`c${index + 2}`);
        await f.runtime.session.prompt("Say ok");
        const request = f.records.at(-1);
        assert.ok(request, JSON.stringify(f.runtime.session.messages.at(-1)));
        assert.equal(request.body.model, "first");
        assert.ok(request.path.startsWith(`/v1/revision-${index}/`));
        assert.equal(f.runtime.services.modelRuntime.getModel(f.provider.provider, "first").contextWindow, 200000 + index * 100000);
        assert.equal(api === "openai-responses" ? request.body.max_output_tokens : request.body.max_tokens ?? request.body.max_completion_tokens, 1234 + index);
        assert.equal(request.headers[api === "anthropic-messages" ? "x-api-key" : "authorization"], api === "anthropic-messages" ? f.provider.apiKey : `Bearer ${f.provider.apiKey}`);
        assert.equal(f.runtime.session.getLastAssistantText(), "ok");
        assert.equal(JSON.parse(readFileSync(join(f.dir, "ack-1"))).configRevision, `p${index + 2}`);
        assert.equal(existsSync(join(f.dir, "sent-1")), false);
        assert.equal(f.runtime.services.settingsManager.getCompactionSettings(f.runtime.session.model).reserveTokens, 16384 + 1234 + index);
    }
    const count = f.records.length;
    f.provider.enabled = false; f.save("disabled");
    await assert.rejects(f.runtime.session.prompt("blocked"), /provider-disabled/);
    assert.equal(f.records.length, count);
    f.providers.length = 0; f.save("deleted");
    await assert.rejects(f.runtime.session.prompt("blocked"), /provider-deleted/);
    assert.equal(f.records.length, count);
});

test("real SDK tool continuation reads pane-local change without polling; other pane keeps model", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    // Recreate with an ordinary extension tool (no private runtime mutation).
    f.runtime.session.dispose();
    f.control.close();
    let compactions = 0;
    const resourceOptions = {
        noExtensions: true, noSkills: true, noThemes: true, noPromptTemplates: true, noContextFiles: true,
        extensionFactories: [(pi) => {
            pi.on("session_before_compact", () => { compactions++; });
            pi.registerTool({ name: "boundary", label: "Boundary", description: "Test boundary", parameters: { type: "object", properties: {} }, execute: async () => {
            f.selection.id = "after-tool"; f.selection.selectionRevision = "s2";
            f.provider.compressionThreshold = 30000; f.save("c2");
            return { content: [{ type: "text", text: "tool data ".repeat(15000) }], details: undefined };
        } }); }],
    };
    const make = (paneId) => {
        const control = new Control({ controlDir: f.dir, paneId }).start();
        f.controls.push(control);
        return createManagedRuntimeFactory({ sdk: f.sdk, ai: f.ai, adapters: f.adapters, control, startupSettings: f.runtime.services.settingsManager, watchControl: false,
        trust: { resolveProjectTrusted: async () => false, context: () => ({ hasUI: false }) }, resourceOptions,
        modelRuntimeFactory: () => f.sdk.ModelRuntime.create({ modelsPath: null, allowModelNetwork: false, credentials: { read: async () => undefined, list: async () => [], modify: async () => {}, delete: async () => {} } }),
    });
    };
    const runtime = await f.sdk.createAgentSessionRuntime(make(1), { cwd: f.cwd, agentDir: f.agentDir, sessionManager: f.sdk.SessionManager.inMemory(f.cwd) });
    t.after(() => runtime.dispose());
    await runtime.session.bindExtensions({});
    f.save("c1", 2, { ...f.selection, paneId: 2, id: "other-pane" });
    const second = await f.sdk.createAgentSessionRuntime(make(2), { cwd: f.cwd, agentDir: f.agentDir, sessionManager: f.sdk.SessionManager.inMemory(f.cwd) });
    t.after(() => second.dispose());
    await second.session.bindExtensions({});
    f.tool(); await runtime.session.prompt("Call boundary");
    assert.equal(f.records[0].body.model, "first");
    assert.ok(f.records.slice(1).every((request) => request.body.model === "after-tool"));
    assert.ok(compactions > 0, "native capacity check at tool continuation actually compacted");
    assert.ok(runtime.session.sessionManager.getBranch().some((entry) => entry.type === "compaction"));
    await second.session.prompt("Say ok");
    assert.equal(f.records.at(-1).body.model, "other-pane");
});

test("real SDK settings reload/save/trust and new/resume/fork keep isolated policy", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    const identity = readFileSync(join(f.dir, "instance-1"), "utf8");
    assert.equal(existsSync(join(f.dir, "sent-1")), false);
    const settings = f.runtime.services.settingsManager;
    const source = readFileSync(join(f.agentDir, "settings.json"), "utf8");
    settings.setTheme("light"); settings.setCompactionEnabled(false); await settings.flush();
    await settings.reload();
    assert.equal(settings.getTheme(), "light");
    assert.equal(settings.getCompactionSettings(f.runtime.session.model).enabled, false);
    assert.equal(settings.getCompactionSettings(f.runtime.session.model).reserveTokens, 32384);
    settings.setProjectTrusted(true); settings.setProjectTrusted(false);
    assert.equal(settings.getCompactionSettings(f.runtime.session.model).reserveTokens, 32384);
    assert.equal(readFileSync(join(f.agentDir, "settings.json"), "utf8"), source);
    await f.runtime.session.reload();
    await f.runtime.session.prompt("before fork");
    const user = f.runtime.session.sessionManager.getBranch().find((entry) => entry.type === "message" && entry.message.role === "user");
    await f.runtime.fork(user.id);
    assert.equal(readFileSync(join(f.dir, "instance-1"), "utf8"), identity);
    assert.equal(f.runtime.services.settingsManager.getCompactionSettings(f.runtime.session.model).reserveTokens, 32384);
    await f.runtime.newSession();
    assert.equal(readFileSync(join(f.dir, "instance-1"), "utf8"), identity);
    assert.equal(f.runtime.services.settingsManager.getTheme(), "light", "pane-local preferences survive runtime replacements");
    assert.equal(f.runtime.services.settingsManager.getCompactionSettings(f.runtime.session.model).reserveTokens, 32384);
    const persisted = await createSessionManager(f.sdk, { sessionId: "managed-test" }, f.cwd, join(f.dir, "sessions"));
    persisted.appendMessage({ role: "user", content: "saved", timestamp: Date.now() });
    persisted.appendMessage({ role: "assistant", content: [{ type: "text", text: "ok" }], provider: f.provider.provider, api: f.provider.api, model: "first", stopReason: "stop", timestamp: Date.now(), usage: { input: 1, output: 1, cacheRead: 0, cacheWrite: 0, totalTokens: 2, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } } });
    await f.runtime.switchSession(persisted.getSessionFile());
    assert.equal(readFileSync(join(f.dir, "instance-1"), "utf8"), identity);
    assert.equal(f.runtime.services.settingsManager.getCompactionSettings(f.runtime.session.model).reserveTokens, 32384);
    assert.equal(readFileSync(join(f.agentDir, "settings.json"), "utf8"), source);
});

test("standard InteractiveMode accepts managed runtime and injected terminal without alternate UI", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    const output = [];
    const terminal = {
        columns: 100, rows: 30, kittyProtocolActive: false,
        start() {}, stop() {}, drainInput: async () => {}, write: (text) => output.push(text),
        moveBy() {}, hideCursor() {}, showCursor() {}, clearLine() {}, clearFromCursor() {}, clearScreen() {},
        setTitle() {}, setProgress() {}, setProgramStatus() {},
    };
    f.sdk.initTheme("dark", false);
    const interactive = new f.sdk.InteractiveMode(f.runtime, { terminal, tuiMode: "regular" });
    await interactive.init();
    interactive.stop();
    assert.ok(output.length > 0);
    assert.equal(f.runtime.session.model.provider, "tty7-managed");
});

test("launcher actual print startup, continue/session/fork arguments and missing-selection fail closed", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    // The subprocess, not this SDK fixture, owns the pane for these lifecycle tests.
    f.runtime.dispose(); f.control.close();
    const launcher = fileURLToPath(new URL("./launcher.mjs", import.meta.url));
    const run = (args, controlDir = f.dir) => new Promise((resolve) => {
        const child = spawn(process.execPath, [launcher, "--tty7-pane", "1", "--tty7-control-dir", controlDir, "--tty7-sdk", sdkPath, ...args], {
            cwd: f.cwd, env: { ...process.env, PI_CODING_AGENT_DIR: f.agentDir, PI_OFFLINE: "1", PI_SKIP_VERSION_CHECK: "1" }, stdio: ["pipe", "pipe", "pipe"],
        });
        let stdout = "", stderr = "";
        child.stdout.on("data", (data) => { stdout += data; }); child.stderr.on("data", (data) => { stderr += data; });
        child.on("close", (code) => resolve({ code, stdout, stderr })); child.stdin.end();
    });
    const base = ["--no-extensions", "--no-context-files", "--no-skills", "--no-themes", "--session-dir", join(f.dir, "cli-sessions")];
    let result = await run([...base, "--session-id", "cli-test", "--print", "Say ok"]);
    assert.equal(result.code, 0, result.stderr); assert.match(result.stdout, /ok/);
    result = await run([...base, "--continue", "--print", "Continue"]); assert.equal(result.code, 0, result.stderr);
    result = await run([...base, "--session", "cli-test", "--print", "Continue"]); assert.equal(result.code, 0, result.stderr);
    result = await run([...base, "--fork", "cli-test", "--session-id", "cli-fork", "--print", "Continue"]); assert.equal(result.code, 0, result.stderr);
    result = await run([...base, "--no-session", "--print", "No fallback"], f.agentDir);
    assert.equal(result.code, 1); assert.match(result.stderr, /configure-pane-provider-first|ack-write-failed/);
    result = await run(["install", "fake-package"]); assert.equal(result.code, 1); assert.match(result.stderr, /management-command-use-original-pi/);
    result = await run([...base, "--model", "other", "--print", "No fallback"]); assert.equal(result.code, 1); assert.match(result.stderr, /unsupported-argument-model/);
    result = await run([...base, "--unknown-fictional-secret=fictional-secret-value", "--print", "No fallback"]);
    assert.equal(result.code, 1); assert.match(result.stderr, /unknown-pi-option/); assert.match(result.stderr, /--help/);
    assert.doesNotMatch(result.stderr, /runtime-resource-load-failed|fictional-secret/);
    const explicit = join(f.dir, "flags.js");
    writeFileSync(explicit, 'export default (pi) => { pi.registerFlag("managed-known", { type: "string", description: "test" }); };');
    result = await run([...base, "--extension", explicit, "--managed-known", "fictional-value", "--print", "Say ok"]);
    assert.equal(result.code, 0, result.stderr);
    result = await run([...base, "--extension", explicit, "--managed-known", "--print", "No fallback"]);
    assert.equal(result.code, 1); assert.match(result.stderr, /extension-option-requires-value/); assert.match(result.stderr, /--help/);
    writeFileSync(explicit, 'throw new Error("fictional-extension-body-secret");');
    result = await run([...base, "--extension", explicit, "--unknown-fictional-secret", "--print", "No fallback"]);
    assert.equal(result.code, 1); assert.match(result.stderr, /unknown-pi-option/);
    assert.doesNotMatch(result.stderr + result.stdout, /fictional-extension-body-secret|unknown-fictional-secret/);
});

async function trustRuntime(t, f, { parsed = {}, context = () => ({ hasUI: false, mode: "print", ui: {} }), store = { get: () => null, set: () => { throw new Error("unexpected trust write"); } } } = {}) {
    await f.runtime.dispose();
    const factory = createManagedRuntimeFactory({ sdk: f.sdk, ai: f.ai, adapters: f.adapters, control: f.control,
        startupSettings: createIsolatedSettings(f.sdk, { cwd: f.cwd, agentDir: f.agentDir }), watchControl: false, parsed: { noTools: true, ...parsed },
        trust: { store, context, resolveProjectTrusted: (input) => resolveProjectTrust({ ...input, sdk: f.sdk, store: input.trustStore, context: input.projectTrustContext }) },
        resourceOptions: { noSkills: true, noThemes: true, noPromptTemplates: true, noContextFiles: true },
        modelRuntimeFactory: () => f.sdk.ModelRuntime.create({ modelsPath: null, allowModelNetwork: false, credentials: { read: async () => undefined, list: async () => [], modify: async () => {}, delete: async () => {} } }),
    });
    const runtime = await f.sdk.createAgentSessionRuntime(factory, { cwd: f.cwd, agentDir: f.agentDir, sessionManager: f.sdk.SessionManager.inMemory(f.cwd) });
    await runtime.session.bindExtensions({});
    runtime.setRebindSession((session) => session.bindExtensions({}));
    t.after(() => runtime.dispose());
    return runtime;
}

function addMarkedProjectExtension(cwd, marker) {
    mkdirSync(join(cwd, ".pi/extensions"), { recursive: true });
    writeFileSync(join(cwd, ".pi/extensions/marker.js"), `import { appendFileSync } from "node:fs"; export default () => { appendFileSync(${JSON.stringify(marker)}, "executed\\n"); };`);
}

for (const policy of ["never", "ask"]) {
    test(`real SDK empty project -> added extension -> reload/new rechecks ${policy}; approval and revocation are current`, { skip: !sdkPath }, async (t) => {
        const f = await fixture(t);
        let saved = null;
        const runtime = await trustRuntime(t, f, { store: { get: () => saved, set: () => { throw new Error("unexpected trust write"); } } });
        assert.equal(runtime.services.settingsManager.isProjectTrusted(), true, "empty workspace needs no approval");
        runtime.services.settingsManager.setDefaultProjectTrust(policy);
        runtime.services.settingsManager.setTheme("light");
        await runtime.services.settingsManager.flush();
        const original = readFileSync(join(f.agentDir, "settings.json"), "utf8");
        const marker = join(f.dir, "executed.txt");
        addMarkedProjectExtension(f.cwd, marker);
        await runtime.session.reload();
        assert.equal(runtime.services.settingsManager.isProjectTrusted(), false);
        assert.equal(existsSync(marker), false, "reload must not inherit implicit empty-workspace trust");
        await runtime.newSession();
        assert.equal(existsSync(marker), false, "new must not cache implicit empty-workspace trust");
        assert.equal(runtime.services.settingsManager.getTheme(), "light");
        assert.equal(runtime.services.settingsManager.getDefaultProjectTrust(), policy);
        saved = true; // Equivalent to the user's explicit /trust approval in the trust store.
        await runtime.session.reload();
        assert.equal(runtime.services.settingsManager.isProjectTrusted(), true);
        assert.equal(readFileSync(marker, "utf8"), "executed\n");
        saved = false;
        await runtime.session.reload();
        await runtime.newSession();
        assert.equal(runtime.services.settingsManager.isProjectTrusted(), false);
        assert.equal(readFileSync(marker, "utf8"), "executed\n", "revocation must apply at the next resource load");
        assert.equal(readFileSync(join(f.agentDir, "settings.json"), "utf8"), original);
    });
}

test("real SDK reload uses bound TUI trust UI; only user approval executes new project resource", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    const runtime = await trustRuntime(t, f);
    const marker = join(f.dir, "executed.txt");
    addMarkedProjectExtension(f.cwd, marker);
    let approve = false, prompts = 0;
    await runtime.session.bindExtensions({ mode: "tui", uiContext: {
        select: async (_title, choices) => { prompts++; return approve ? choices[0] : choices[1]; },
        notify() {},
    } });
    await runtime.session.reload();
    assert.equal(prompts, 1); assert.equal(existsSync(marker), false);
    approve = true;
    await runtime.session.reload();
    assert.equal(prompts, 2); assert.equal(readFileSync(marker, "utf8"), "executed\n");
    approve = false;
    await runtime.session.reload();
    assert.equal(prompts, 3); assert.equal(readFileSync(marker, "utf8"), "executed\n");
});

test("real SDK personal trust owner is reloaded on reload/new and CLI approval overrides it", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    const decision = join(f.dir, "decision.txt");
    writeFileSync(decision, "no");
    mkdirSync(join(f.agentDir, "extensions"));
    writeFileSync(join(f.agentDir, "extensions/owner.js"), `import { readFileSync } from "node:fs"; export default pi => pi.on("project_trust", () => ({ trusted: readFileSync(${JSON.stringify(decision)}, "utf8") }));`);
    const runtime = await trustRuntime(t, f);
    runtime.services.settingsManager.setDefaultProjectTrust("always");
    const marker = join(f.dir, "executed.txt");
    addMarkedProjectExtension(f.cwd, marker);
    await runtime.session.reload(); await runtime.newSession();
    assert.equal(existsSync(marker), false, "personal deny owns decision even with always policy");
    writeFileSync(decision, "yes");
    await runtime.session.reload();
    assert.equal(readFileSync(marker, "utf8"), "executed\n");
    writeFileSync(decision, "no");
    await runtime.newSession();
    assert.equal(readFileSync(marker, "utf8"), "executed\n", "new rechecks current personal owner");
    await runtime.dispose();
    const approved = await trustRuntime(t, f, { parsed: { projectTrustOverride: true } });
    assert.equal(approved.services.settingsManager.isProjectTrusted(), true);
    assert.equal(readFileSync(marker, "utf8"), "executed\nexecuted\n");
    await approved.dispose();
    writeFileSync(decision, "yes");
    const denied = await trustRuntime(t, f, { parsed: { projectTrustOverride: false } });
    assert.equal(denied.services.settingsManager.isProjectTrusted(), false);
    await denied.session.reload(); await denied.newSession();
    assert.equal(readFileSync(marker, "utf8"), "executed\nexecuted\n");
});

test("real SDK cwd switch rechecks trust and separates project preferences while keeping pane preferences", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    const other = join(f.dir, "other-project"); mkdirSync(other);
    const marker = join(f.dir, "other-executed.txt"); addMarkedProjectExtension(other, marker);
    const trusted = new Set();
    const runtime = await trustRuntime(t, f, { store: { get: cwd => trusted.has(cwd) ? true : null, set: () => {} } });
    runtime.services.settingsManager.setDefaultProjectTrust("never");
    runtime.services.settingsManager.setTheme("light");
    runtime.services.settingsManager.setProjectSkillPaths(["project-a-only"]);
    const saved = f.sdk.SessionManager.create(other, join(f.dir, "switch-sessions"));
    saved.appendMessage({ role: "user", content: "saved in other cwd", timestamp: Date.now() });
    await runtime.switchSession(saved.getSessionFile());
    assert.equal(runtime.cwd, other);
    assert.equal(runtime.services.settingsManager.isProjectTrusted(), false);
    assert.equal(existsSync(marker), false);
    assert.equal(runtime.services.settingsManager.getTheme(), "light");
    assert.equal(runtime.services.settingsManager.getProjectSettings().skills, undefined);
    trusted.add(other);
    await runtime.newSession();
    assert.equal(readFileSync(marker, "utf8"), "executed\n");
    const a = f.sdk.SessionManager.create(f.cwd, join(f.dir, "switch-sessions"));
    a.appendMessage({ role: "user", content: "saved in initial cwd", timestamp: Date.now() });
    await runtime.switchSession(a.getSessionFile());
    assert.deepEqual(runtime.services.settingsManager.getProjectSettings().skills, ["project-a-only"]);
    const aMarker = join(f.dir, "a-executed.txt"); addMarkedProjectExtension(f.cwd, aMarker);
    await runtime.session.reload();
    assert.equal(runtime.services.settingsManager.isProjectTrusted(), false);
    assert.equal(existsSync(aMarker), false, "other cwd approval must not bless the empty project's future resources");
});

test("untrusted project does not execute extension; explicit trust and personal trust owner are honored", { skip: !sdkPath }, async (t) => {
    const f = await fixture(t);
    const context = { hasUI: false, mode: "print", ui: {} };
    const store = { get: () => null, set: () => { throw new Error("unexpected remembered trust"); } };
    mkdirSync(join(f.cwd, ".pi/extensions"), { recursive: true });
    writeFileSync(join(f.cwd, ".pi/extensions/unsafe.js"), 'throw new Error("project extension ran");');
    assert.equal(await resolveProjectTrust({ sdk: f.sdk, cwd: f.cwd, store, extensionsResult: { extensions: [] }, context }), false);
    assert.equal(await resolveProjectTrust({ sdk: f.sdk, cwd: f.cwd, store, trustOverride: true, extensionsResult: { extensions: [] }, context }), true);
    const extensionsResult = { extensions: [{ handlers: new Map([["project_trust", [async () => ({ trusted: "no" })]]]) }] };
    assert.equal(await resolveProjectTrust({ sdk: f.sdk, cwd: f.cwd, store, defaultProjectTrust: "always", extensionsResult, context }), false);
    const result = await f.factory({ cwd: f.cwd, agentDir: f.agentDir, sessionManager: f.sdk.SessionManager.inMemory(f.cwd) });
    t.after(() => result.session.dispose());
    assert.equal(result.services.settingsManager.isProjectTrusted(), false);
    assert.equal(result.services.resourceLoader.getExtensions().errors.length, 0);
});
