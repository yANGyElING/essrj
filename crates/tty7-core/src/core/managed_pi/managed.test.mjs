import assert from "node:assert/strict";
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { createServer } from "node:http";
import { Control, capacity, createIsolatedSettings } from "./control.mjs";
import { ManagedSession, createManagedDispatch, installCompactionPolicy } from "./runtime.mjs";
import { parseManagedArgs, validateManagedArgs, applyHttpProxy } from "./launcher.mjs";

const UUID = "11111111-1111-4111-8111-111111111111";
function fixture(t) {
    const dir = mkdtempSync(join(tmpdir(), "tty7-managed-unit-"));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const provider = { providerUuid: UUID, provider: `tty7-${UUID}`, enabled: true, revision: "p1", api: "openai-completions", baseUrl: "http://127.0.0.1:9999/v1", apiKey: "fictional", contextWindow: 200000, maxTokens: 16000, compressionThreshold: "auto" };
    const selection = { v: 3, paneId: 1, providerUuid: UUID, id: "one", selectionRevision: "s1" };
    const save = (revision = "c1") => {
        writeFileSync(join(dir, "providers.json"), JSON.stringify({ v: 3, revision, providers: [provider] }));
        writeFileSync(join(dir, "model-1"), JSON.stringify(selection));
    };
    save();
    return { dir, provider, selection, save, control: new Control({ controlDir: dir, paneId: "1", instanceId: "test-instance" }) };
}

test("process identity is exclusive, restart rebinds without rewriting selection, and stale close cannot erase replacement", (t) => {
    const f = fixture(t);
    const identityPath = join(f.dir, "instance-1");
    const modelPath = join(f.dir, "model-1");
    f.control.start();
    assert.deepEqual(JSON.parse(readFileSync(identityPath)), { v: 3, paneId: 1, instanceId: "test-instance" });
    if (process.platform !== "win32") assert.equal(statSync(identityPath).mode & 0o777, 0o600);
    const second = new Control({ controlDir: f.dir, paneId: 1, instanceId: "replacement" });
    assert.throws(() => second.start(), /pane-instance-already-running/);
    f.selection.instanceId = "test-instance"; f.save();
    const selected = readFileSync(modelPath, "utf8");
    f.control.ack(f.control.read());
    f.control.close();
    for (const name of ["instance", "ack", "sent"]) assert.equal(existsSync(join(f.dir, `${name}-1`)), false);
    assert.equal(readFileSync(modelPath, "utf8"), selected);
    second.start();
    assert.equal(JSON.parse(readFileSync(identityPath)).selectionInstanceId, "test-instance");
    assert.equal(second.read().selection.selectionRevision, "s1");
    assert.equal(readFileSync(modelPath, "utf8"), selected);
    const thirdIdentity = { v: 3, paneId: 1, instanceId: "third-instance" };
    for (const name of ["instance", "ack", "sent"]) writeFileSync(join(f.dir, `${name}-1`), JSON.stringify(thirdIdentity));
    writeFileSync(join(f.dir, "instance-owner-1"), JSON.stringify({ ...thirdIdentity, pid: process.pid, active: true }));
    assert.throws(() => second.read(), /instance-not-current/);
    second.close(); f.control.close();
    for (const name of ["instance", "ack", "sent"]) assert.deepEqual(JSON.parse(readFileSync(join(f.dir, `${name}-1`))), thirdIdentity);
});

test("only proven retired bindings are accepted, including a dead owner; current GUI selections stay intact", (t) => {
    const f = fixture(t);
    f.selection.instanceId = "unknown-instance"; f.save();
    f.control.start();
    assert.throws(() => f.control.read(), /stale-instance/);
    f.control.close();
    const owner = { v: 3, paneId: 1, instanceId: "dead-instance", pid: 2147483647, active: true };
    writeFileSync(join(f.dir, "instance-owner-1"), JSON.stringify(owner));
    writeFileSync(join(f.dir, "instance-1"), JSON.stringify(owner));
    f.selection.instanceId = owner.instanceId; f.save();
    const replacement = new Control({ controlDir: f.dir, paneId: 1 });
    replacement.start();
    assert.equal(replacement.read().selection.instanceId, owner.instanceId);
    f.selection.instanceId = replacement.instanceId; f.selection.id = "new-click"; f.selection.selectionRevision = "s2"; f.save();
    assert.equal(replacement.read().selection.id, "new-click");
    f.selection.instanceId = "unknown-instance"; f.save();
    assert.throws(() => replacement.read(), /stale-instance/);
    replacement.close();
});

test("adoption is not send proof; unrelated provider revisions cannot reject the final send", async (t) => {
    const f = fixture(t);
    f.control.start();
    f.control.ack(f.control.read());
    assert.equal(existsSync(join(f.dir, "sent-1")), false);
    let fetched = 0;
    const ai = { lazyStream: (_model, fn) => fn(), estimateContextTokens: () => ({ tokens: 100 }) };
    const adapters = { "openai-completions": { async streamSimple(model, _context, options) {
        await options.onPayload({}, model);
        return options.fetch("http://127.0.0.1/fake", {});
    } } };
    const dispatch = createManagedDispatch({ control: f.control, ai, adapters });
    await dispatch({ provider: f.provider.provider, id: "one" }, { messages: [] }, {
        onPayload: async () => writeFileSync(join(f.dir, "providers.json"), JSON.stringify({ v: 3, revision: "unrelated-edit", providers: [f.provider, { providerUuid: "22222222-2222-4222-8222-222222222222", revision: "other-p2" }] })),
        fetch: () => { fetched++; assert.equal(existsSync(join(f.dir, "sent-1")), false); },
    });
    assert.equal(fetched, 1);
    assert.equal(JSON.parse(readFileSync(join(f.dir, "ack-1"))).status, "adopted");
    writeFileSync(join(f.dir, "sent-1"), "broken historical receipt");
    await assert.rejects(dispatch({ provider: f.provider.provider, id: "one" }, { messages: [] }, {
        onPayload: async () => { f.provider.revision = "p2"; f.save("changed"); }, fetch: () => { fetched++; },
    }), /configuration-changed-before-send/);
    assert.equal(fetched, 1);
    assert.equal(readFileSync(join(f.dir, "sent-1"), "utf8"), "broken historical receipt");
    f.control.close();
});

test("pane selection barrier rejects at final fetch with zero HTTP, isolates panes, and retry adopts B", async (t) => {
    const f = fixture(t);
    let http = 0;
    const received = [];
    const server = createServer((request, response) => {
        http++;
        let body = "";
        request.on("data", (chunk) => { body += chunk; });
        request.on("end", () => {
            received.push(JSON.parse(body));
            response.writeHead(200); response.end("ok");
        });
    });
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    t.after(() => new Promise((resolve) => server.close(resolve)));
    const url = `http://127.0.0.1:${server.address().port}/v1/chat/completions`;
    f.provider.baseUrl = url; f.save();
    f.control.start();
    f.selection.instanceId = f.control.instanceId; f.save();
    const old = readFileSync(join(f.dir, "model-1"), "utf8");
    const barrier = join(f.dir, "selection-block-1");
    const ai = { lazyStream: (_model, fn) => fn(), estimateContextTokens: () => ({ tokens: 100 }) };
    let beforeFetch = () => {};
    const adapters = { "openai-completions": { async streamSimple(model, _context, options) {
        const payload = await options.onPayload({ model: model.id }, model);
        beforeFetch(); // AFTER async payload validation: only final fetch gate can catch this.
        const response = await options.fetch(url, { method: "POST", body: JSON.stringify(payload) });
        return response.text();
    } } };
    const dispatch = createManagedDispatch({ control: f.control, ai, adapters });
    const selected = { provider: f.provider.provider, id: "one" };
    beforeFetch = () => writeFileSync(barrier, JSON.stringify({ v: 3, paneId: 1, selectionRevision: "failed-click", instanceId: f.control.instanceId }));
    await assert.rejects(dispatch(selected, { messages: [] }), /selection-pending-sync/);
    assert.equal(http, 0, "final gate prevented actual loopback HTTP");
    assert.equal(readFileSync(join(f.dir, "model-1"), "utf8"), old, "old valid selection survives failed write");
    assert.equal(existsSync(join(f.dir, "sent-1")), false);
    beforeFetch = () => {};
    await assert.rejects(dispatch(selected, { messages: [] }), /selection-pending-sync/);
    assert.equal(http, 0, "subsequent requests cannot reuse the old complete file");
    // Closing an old instance must not remove another selection transaction's barrier.
    const stale = new Control({ controlDir: f.dir, paneId: 1, instanceId: "stale" });
    stale.close();
    assert.equal(existsSync(barrier), true);

    // A separate pane still sends while pane 1 is blocked.
    writeFileSync(join(f.dir, "model-2"), JSON.stringify({ ...f.selection, paneId: 2, instanceId: undefined }));
    const other = new Control({ controlDir: f.dir, paneId: 2 }); other.start();
    const otherDispatch = createManagedDispatch({ control: other, ai, adapters });
    assert.equal(await otherDispatch(selected, { messages: [] }), "ok");
    assert.equal(http, 1);
    rmSync(barrier); mkdirSync(barrier);
    await assert.rejects(dispatch(selected, { messages: [] }), /selection-pending-sync/);
    assert.equal(http, 1, "unexpected barrier type also fails closed");
    rmSync(barrier, { recursive: true });
    // Mimic a successful GUI retry: publish B while blocked, then release.
    writeFileSync(barrier, JSON.stringify({ v: 3, paneId: 1, selectionRevision: "retry" }));
    f.selection.id = "two"; f.selection.selectionRevision = "retry"; f.save();
    assert.throws(() => f.control.read(), /selection-pending-sync/);
    rmSync(barrier);
    assert.equal(await dispatch({ ...selected, id: "two" }, { messages: [] }), "ok");
    assert.equal(http, 2);
    assert.equal(received.at(-1).model, "two");
    other.close(); f.control.close();
});

test("effort content revisions do not depend on mtime; startup-only and wrong-instance commands are not live", (t) => {
    const f = fixture(t);
    const path = join(f.dir, "effort-1");
    const write = command => { writeFileSync(path, JSON.stringify(command)); utimesSync(path, 1, 1); };
    const command = { v: 3, paneId: 1, instanceId: f.control.instanceId, revision: "r1", level: "high" };
    write(command); assert.equal(f.control.readEffort().level, "high");
    write({ ...command, revision: "r2", level: "low" }); assert.equal(f.control.readEffort().level, "low");
    write({ ...command, instanceId: "retired" }); assert.equal(f.control.readEffort(), undefined);
    for (const instanceId of [null, undefined]) {
        write({ ...command, instanceId });
        assert.equal(f.control.readEffort(), undefined);
        assert.equal(f.control.readEffort({ startup: true }).level, "high");
    }
    writeFileSync(path, "high");
    assert.equal(f.control.readEffort(), undefined);
    assert.equal(f.control.readEffort({ startup: true }).level, "high");
});

test("capacity is strict and supports parent maxOutput schema", () => {
    assert.deepEqual(capacity({ contextWindow: 200000, maxOutput: 16000, compressionThreshold: "auto" }), { contextWindow: 200000, maxTokens: 16000, threshold: 167616, reserveTokens: 32384 });
    assert.equal(capacity({ contextWindow: 1000000, maxTokens: 64000, compressionThreshold: 200000 }).reserveTokens, 800000);
    for (const contextWindow of ["200k", "200000x", 0, 16000, Infinity]) {
        assert.throws(() => capacity({ contextWindow, maxTokens: 16000, compressionThreshold: "auto" }), /invalid-capacity/);
    }
    assert.throws(() => capacity({ contextWindow: 200000, maxTokens: 16000, compressionThreshold: 180000 }), /invalid-threshold/);
});

test("v3 pane/instance/revision ACK; disabled, deleted, malformed fail closed without secrets", (t) => {
    const f = fixture(t);
    f.control.ack(f.control.read());
    let ack = JSON.parse(readFileSync(join(f.dir, "ack-1")));
    assert.equal(ack.paneId, 1);
    assert.equal(ack.instanceId, "test-instance");
    assert.equal(ack.selectionRevision, "s1");
    assert.equal(ack.configRevision, "p1");
    writeFileSync(join(f.dir, "providers.block"), "");
    assert.throws(() => f.control.read(), /provider-configuration-pending-sync/);
    rmSync(join(f.dir, "providers.block"));
    mkdirSync(join(f.dir, "providers.block"));
    assert.throws(() => f.control.read(), /provider-configuration-pending-sync/);
    rmSync(join(f.dir, "providers.block"), { recursive: true });
    f.provider.apiKey = "fictional-new-secret";
    f.provider.revision = "p2";
    f.save("c2");
    f.control.ack(f.control.read());
    ack = JSON.parse(readFileSync(join(f.dir, "ack-1")));
    assert.equal(ack.configRevision, "p2");
    assert.equal(ack.status, "adopted");
    assert.ok(!JSON.stringify(ack).includes("secret"));
    f.provider.enabled = false;
    f.save("c3");
    assert.throws(() => f.control.read(), /provider-disabled/);
    assert.equal(JSON.parse(readFileSync(join(f.dir, "ack-1"))).status, "error");
    writeFileSync(join(f.dir, "providers.json"), JSON.stringify({ v: 3, revision: "c4", providers: [] }));
    assert.throws(() => f.control.read(), /provider-deleted/);
    f.provider.enabled = true;
    f.selection.instanceId = "old-instance";
    f.save();
    assert.throws(() => f.control.read(), /stale-instance/);
    writeFileSync(join(f.dir, "model-1"), '{"secret":"fictional-new-secret"');
    assert.throws(() => f.control.read(), (error) => !error.message.includes("fictional"));
});

test("every dispatch refreshes API/url/key/output; final async hook gate refuses stale snapshot", async (t) => {
    const f = fixture(t);
    const calls = [];
    const ai = { lazyStream: (_model, fn) => fn(), estimateContextTokens: () => ({ tokens: 100 }) };
    const adapters = Object.fromEntries(["openai-completions", "openai-responses", "anthropic-messages"].map((api) => [api, {
        async streamSimple(model, context, options) {
            const payload = await options.onPayload({ model: "wrong", max_tokens: 999999, max_output_tokens: 999999, thinking: { budget_tokens: 99999 }, fallbacks: ["other"] }, model);
            await options.fetch("http://127.0.0.1/fake", { headers: { authorization: "Bearer stale", "x-api-key": "stale" } });
            calls.push({ api, model, options, payload });
            return "ok";
        },
    }]));
    const dispatch = createManagedDispatch({ control: f.control, ai, adapters });
    const selectedModel = { provider: f.provider.provider, id: "one" };
    const fetch = async (_input, init) => {
        assert.equal(existsSync(join(f.dir, "sent-1")), false);
        assert.equal(init.redirect, "error");
        assert.equal(init.headers.get("authorization"), f.provider.api === "anthropic-messages" ? null : `Bearer ${f.provider.apiKey}`);
        assert.equal(init.headers.get("x-api-key"), f.provider.api === "anthropic-messages" ? f.provider.apiKey : null);
    };
    for (const api of Object.keys(adapters)) {
        f.provider.api = api;
        f.provider.apiKey = `fictional-${api}`;
        f.provider.baseUrl = `http://127.0.0.1:9998/${api}`;
        f.provider.maxTokens = 1234;
        f.save(api);
        assert.equal(await dispatch(selectedModel, { messages: [] }, { maxTokens: 999999, maxRetries: 99, fetch }), "ok");
        const last = calls.at(-1);
        assert.equal(last.api, api);
        assert.equal(last.model.baseUrl, f.provider.baseUrl);
        assert.equal(last.options.apiKey, f.provider.apiKey);
        assert.equal(last.options.maxRetries, 0);
        assert.equal(last.options.transport, "sse");
        assert.equal(last.options.maxTokens, 1234);
        assert.equal(last.payload.max_tokens, 1234);
        assert.equal(last.payload.max_output_tokens, 1234);
        assert.equal(last.payload.thinking.budget_tokens, 210);
        assert.equal(last.payload.fallbacks, undefined);
    }
    const count = calls.length;
    await assert.rejects(dispatch(selectedModel, { messages: [] }, { fetch, onPayload: async () => { writeFileSync(join(f.dir, "providers.block"), ""); } }), /provider-configuration-pending-sync/);
    assert.equal(calls.length, count);
    rmSync(join(f.dir, "providers.block"));
    await assert.rejects(dispatch(selectedModel, { messages: [] }, { fetch, onPayload: async () => { f.provider.enabled = false; f.save("disabled"); } }), /provider-disabled/);
    assert.equal(calls.length, count);
    f.provider.enabled = true; f.save();
    const exhausted = createManagedDispatch({ control: f.control, ai: { ...ai, estimateContextTokens: () => ({ tokens: 199000 }) }, adapters });
    await assert.rejects(exhausted(selectedModel, { messages: [] }, { fetch }), /context-budget-exhausted-after-compaction/);
    assert.equal(calls.length, count);
});

test("public virtual route and prepareRequest synchronize; no private compaction mutation or model_select ACK dependency", async (t) => {
    const f = fixture(t);
    const events = [];
    const settings = { getCompactionSettings: () => ({ enabled: true, reserveTokens: 1, keepRecentTokens: 20000 }) };
    const virtuals = new Map();
    const routes = new Map();
    const services = { settingsManager: settings, modelRuntime: {
        registerNativeProvider() {},
        registerVirtualModel(definition) { virtuals.set(definition.id, { ...definition }); routes.set(definition.id, definition.route); },
        getModel(_provider, id) { return virtuals.get(id); }, refresh: async () => {},
    } };
    const managed = new ManagedSession({ sdk: {}, ai: {}, adapters: {}, control: f.control, services });
    managed.prepare();
    const session = {
        agent: { state: {}, prepareRequest: async () => events.push(["request", session.agent.state.model.id]) },
        setModel: async (model) => { session.agent.state.model = model; events.push(["set", model.id]); },
        prompt: async () => events.push(["prompt", session.agent.state.model.id]), dispose() {},
    };
    for (const name of ["_checkCompaction", "_compactBeforeNextAssistantResponse", "_runAutoCompaction", "compact"]) {
        session[name] = async () => events.push([name, session.agent.state.model.id]);
    }
    managed.attach(session, { watchControl: false });
    await managed.sync();
    const originalCompaction = session._checkCompaction;
    f.selection.id = "next";
    f.selection.selectionRevision = "s2";
    f.save("c2");
    await session.agent.prepareRequest();
    const routed = await routes.get(managed.virtualId)({ reason: "continuation", thinkingLevel: "off" });
    assert.equal(routed.model.id, "next");
    assert.equal(session._checkCompaction, originalCompaction);
    assert.ok(!Object.hasOwn(session, "_exceedsCompactionThreshold"));
    assert.equal(settings.getCompactionSettings(session.agent.state.model).reserveTokens, 32384);
    f.provider.maxTokens = 20000;
    f.provider.revision = "same-id-new-capacity";
    f.save("same-id-new-capacity");
    await session.agent.prepareRequest();
    assert.equal(settings.getCompactionSettings(session.agent.state.model).reserveTokens, 36384);
    assert.equal(JSON.parse(readFileSync(join(f.dir, "ack-1"))).configRevision, "same-id-new-capacity");
    session.dispose();
    await assert.rejects(managed.sync(), /session-disposed/);
});

test("late adoption from a replaced session cannot overwrite the current session ACK or send", async (t) => {
    const f = fixture(t);
    f.control.start();
    const makeServices = () => {
        const models = new Map();
        return { settingsManager: { getCompactionSettings: () => ({ enabled: true }) }, modelRuntime: {
            registerNativeProvider() {}, registerVirtualModel(model) { models.set(model.id, model); },
            getModel(_provider, id) { return models.get(id); }, refresh: async () => {},
        } };
    };
    const first = new ManagedSession({ sdk: {}, ai: { lazyStream: (_model, fn) => fn() }, adapters: {}, control: f.control, services: makeServices() });
    first.prepare();
    let finish;
    const pendingModel = new Promise((resolve) => { finish = resolve; });
    const session = { agent: { prepareRequest: async () => {} }, setModel: () => pendingModel, prompt: async () => {}, compact: async () => {}, dispose() {} };
    first.attach(session, { watchControl: false });
    const pending = first.sync();
    f.selection.id = "replacement-model"; f.selection.selectionRevision = "s2"; f.save();
    const replacement = new ManagedSession({ sdk: {}, ai: {}, adapters: {}, control: f.control, services: makeServices() });
    await replacement.sync();
    const ack = readFileSync(join(f.dir, "ack-1"), "utf8");
    finish();
    await assert.rejects(pending, /session-disposed/);
    await assert.rejects(first.dispatch({ provider: f.provider.provider, id: "one" }, { messages: [] }), /session-disposed/);
    session.dispose();
    assert.equal(readFileSync(join(f.dir, "ack-1"), "utf8"), ack);
    assert.equal(existsSync(join(f.dir, "instance-1")), true);
    assert.equal(existsSync(join(f.dir, "sent-1")), false);
    f.control.close();
});

test("isolated storage inherits preferences, never writes source, and policy survives manager object rebuild", async (t) => {
    const f = fixture(t);
    const cwd = join(f.dir, "project");
    const agentDir = join(f.dir, "agent");
    mkdirSync(join(cwd, ".pi"), { recursive: true });
    mkdirSync(agentDir);
    writeFileSync(join(agentDir, "settings.json"), '{"theme":"dark","compaction":{"enabled":true}}');
    writeFileSync(join(cwd, ".pi/settings.json"), '{"theme":"project-theme"}');
    const before = readFileSync(join(agentDir, "settings.json"), "utf8");
    let storage;
    const sdk = { CONFIG_DIR_NAME: ".pi", SettingsManager: { fromStorage(value, opts) { storage = value; assert.equal(opts.projectTrusted, false); return {}; } } };
    createIsolatedSettings(sdk, { cwd, agentDir });
    storage.withLock("global", (text) => { assert.equal(JSON.parse(text).theme, "dark"); return '{"theme":"changed"}'; });
    storage.withLock("global", (text) => assert.equal(JSON.parse(text).theme, "changed"));
    assert.equal(readFileSync(join(agentDir, "settings.json"), "utf8"), before);
    const manager = { settings: { compaction: { enabled: true } }, getCompactionSettings() { return { enabled: this.settings.compaction.enabled, reserveTokens: 1, keepRecentTokens: 42 }; } };
    installCompactionPolicy(manager, () => f.control.read());
    manager.settings = { compaction: { enabled: false } };
    assert.deepEqual(manager.getCompactionSettings({ provider: `tty7-${UUID}` }), { enabled: false, reserveTokens: 32384, keepRecentTokens: 42 });
});

test("managed flags and unsupported Pi arguments are explicit", () => {
    assert.equal(parseManagedArgs(["--tty7-pane", "1", "--tty7-control-dir", "temp", "--tty7-sdk", "sdk", "--continue"]).args[0], "--continue");
    assert.throws(() => parseManagedArgs(["--tty7-pane", "1"]), /missing-managed/);
    assert.throws(() => validateManagedArgs({ diagnostics: [], model: "override" }), /unsupported-argument-model/);
    assert.throws(() => validateManagedArgs({ diagnostics: [], mode: "rpc" }), /unsupported-argument-mode/);
    assert.throws(() => validateManagedArgs({ diagnostics: [], fork: "x", continue: true }), /conflicting-session/);
});

test("selectFromCommand validates identity and defers to GUI transactions", (t) => {
    const f = fixture(t);
    assert.throws(() => f.control.selectFromCommand(`tty7-${UUID}`, "one"), /instance-closed/);
    f.control.start();
    assert.throws(() => f.control.selectFromCommand("tty7-managed", "one"), /invalid-provider-uuid/);
    assert.throws(() => f.control.selectFromCommand(`tty7-${UUID}`, " "), /invalid-model-id/);
    writeFileSync(join(f.dir, "providers.json"), JSON.stringify({ v: 3, revision: "c2", providers: [] }));
    assert.throws(() => f.control.selectFromCommand(`tty7-${UUID}`, "one"), /provider-unavailable/);
    f.save();
    writeFileSync(join(f.dir, "selection-block-1"), JSON.stringify({ v: 3, paneId: 1, selectionRevision: "gui-click" }));
    assert.throws(() => f.control.selectFromCommand(`tty7-${UUID}`, "one"), /selection-pending-sync/);
    rmSync(join(f.dir, "selection-block-1"));
    writeFileSync(join(f.dir, "providers.block"), "");
    assert.throws(() => f.control.selectFromCommand(`tty7-${UUID}`, "one"), /provider-configuration-pending-sync/);
    rmSync(join(f.dir, "providers.block"));
    f.control.selectFromCommand(`tty7-${UUID}`, "  two  ");
    const adopted = JSON.parse(readFileSync(join(f.dir, "model-1")));
    assert.equal(adopted.id, "two");
    assert.equal(adopted.source, "model-command");
    assert.equal(adopted.instanceId, "test-instance");
    assert.equal(adopted.paneId, 1);
    assert.match(adopted.selectionRevision, /^[0-9a-f-]{36}$/);
    f.control.close();
});

test("an in-Pi /model pick adopts a published managed model; foreign picks and busy panes revert", async (t) => {
    const f = fixture(t);
    f.provider.name = "Fixture relay";
    f.provider.models = ["one", "two", "three"];
    f.save();
    f.control.start();
    const registered = [];
    const virtuals = new Map();
    const services = { settingsManager: { getCompactionSettings: () => ({ enabled: true }) }, modelRuntime: {
        registerNativeProvider(provider) { registered.push(provider); },
        registerVirtualModel(model) { virtuals.set(model.id, model); },
        getModel(_provider, id) { return virtuals.get(id); }, refresh: async () => {},
    } };
    const managed = new ManagedSession({ sdk: {}, ai: {}, adapters: {}, control: f.control, services });
    managed.prepare();
    // The published catalog becomes one native provider with every curated model.
    assert.equal(registered.length, 1);
    assert.equal(registered[0].name, "Fixture relay");
    assert.deepEqual(registered[0].getModels().map((model) => model.id).sort(), ["one", "three", "two"]);
    const session = {
        agent: { prepareRequest: async () => {} },
        setModel: async (model) => { session.model = model; },
        prompt: async () => {}, compact: async () => {}, dispose() {},
    };
    managed.attach(session, { watchControl: false });
    await managed.sync();
    const firstVirtual = managed.virtualId;
    assert.equal(virtuals.get(firstVirtual).name, "one");
    // A /model pick of a published managed model becomes the pane selection.
    await session.setModel(registered[0].getModels().find((model) => model.id === "two"));
    const adopted = JSON.parse(readFileSync(join(f.dir, "model-1")));
    assert.equal(adopted.id, "two");
    assert.equal(adopted.source, "model-command");
    assert.equal(session.model.provider, "tty7-managed");
    assert.equal(session.model.id, managed.virtualId);
    assert.notEqual(managed.virtualId, firstVirtual);
    assert.equal(virtuals.get(managed.virtualId).name, "two");
    const ack = JSON.parse(readFileSync(join(f.dir, "ack-1")));
    assert.equal(ack.status, "adopted");
    assert.equal(ack.id, "two");
    assert.equal(ack.selectionRevision, adopted.selectionRevision);
    // A foreign provider pick passes through and never rewrites the selection.
    const foreign = { provider: "anthropic", id: "claude-opus-4" };
    await session.setModel(foreign);
    assert.equal(session.model, foreign);
    assert.equal(JSON.parse(readFileSync(join(f.dir, "model-1"))).id, "two");
    // A GUI selection transaction in flight wins; the pick is not adopted.
    writeFileSync(join(f.dir, "selection-block-1"), JSON.stringify({ v: 3, paneId: 1, selectionRevision: "gui-click" }));
    await session.setModel(registered[0].getModels().find((model) => model.id === "three"));
    assert.equal(JSON.parse(readFileSync(join(f.dir, "model-1"))).id, "two");
    rmSync(join(f.dir, "selection-block-1"));
    f.control.close();
});

test("a saved httpProxy setting is applied to the environment and Pi's HTTP stack, and no proxy stays untouched", () => {
    const previous = { http: process.env.HTTP_PROXY, https: process.env.HTTPS_PROXY };
    const undici = {
        EnvHttpProxyAgent: class { constructor(options) { this.options = options; } },
        setGlobalDispatcher(dispatcher) { this.dispatcher = dispatcher; },
        install() { this.installed = true; },
    };
    try {
        delete process.env.HTTP_PROXY; delete process.env.HTTPS_PROXY;
        assert.equal(applyHttpProxy("http://127.0.0.1:7890", undici), true);
        assert.equal(process.env.HTTP_PROXY, "http://127.0.0.1:7890");
        assert.equal(process.env.HTTPS_PROXY, "http://127.0.0.1:7890");
        assert.ok(undici.dispatcher instanceof undici.EnvHttpProxyAgent);
        assert.equal(undici.installed, true);
        // An empty or missing setting must not touch anything.
        assert.equal(applyHttpProxy("", undici), false);
        assert.equal(applyHttpProxy(undefined, undici), false);
        // A Pi install without undici still gets the environment proxy.
        delete process.env.HTTP_PROXY; delete process.env.HTTPS_PROXY;
        assert.equal(applyHttpProxy("http://127.0.0.1:7890", undefined), false);
        assert.equal(process.env.HTTP_PROXY, "http://127.0.0.1:7890");
    } finally {
        for (const [key, value] of Object.entries(previous)) {
            if (value === undefined) delete process.env[key];
            else process.env[key] = value;
        }
    }
});
