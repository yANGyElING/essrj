import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync, existsSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { NativeControl } from "./native_pi_control.mjs";
import { installNativePiBridge } from "./native_pi_bridge.mjs";

function fixture(t) {
    const directory = mkdtempSync(join(tmpdir(), "tty7-native-unit-"));
    const control = new NativeControl({ directory, paneId: 7 }).start();
    t.after(() => { control.close(); rmSync(directory, { recursive: true, force: true }); });
    const state = () => JSON.parse(readFileSync(control.path("state"), "utf8"));
    return { directory, control, state };
}

test("native ownership is exclusive, state projects public fields, close cannot retire a replacement", t => {
    const { directory, control, state } = fixture(t);
    assert.throws(() => new NativeControl({ directory, paneId: 7 }).start(), /instance-already-running/);
    control.publish({ model: { provider: "other", id: "a", baseUrl: "secret-url", apiKey: "secret-key" } });
    assert.equal(state().actual.id, "a");
    assert.doesNotMatch(readFileSync(control.path("state"), "utf8"), /secret/);
    writeFileSync(control.path("owner"), JSON.stringify({ v: 1, paneId: 7, pid: process.pid, instanceId: "replacement", active: true }));
    assert.throws(() => control.assertCurrent(), /instance-not-current/);
    control.close();
    assert.equal(JSON.parse(readFileSync(control.path("owner"))).active, true);
    assert.ok(existsSync(control.path("state")));
});

test("commands require matching protocol, pane, instance and causal sequence", t => {
    const { control } = fixture(t);
    const command = { v: 1, paneId: 7, instanceId: control.instanceId, commandId: "one", baseSequence: 1, provider: "p", id: "b" };
    for (const patch of [{ v: 3 }, { paneId: 8 }, { instanceId: "stale" }, { baseSequence: 0 }, { commandId: "" }]) {
        writeFileSync(control.path("command"), JSON.stringify({ ...command, ...patch }));
        assert.throws(() => control.command(), /invalid-command/);
    }
    writeFileSync(control.path("command"), JSON.stringify(command));
    assert.deepEqual(control.command(), command);
});

function bridgeFixture(t) {
    const f = fixture(t);
    const handlers = new Map();
    const models = ["a", "b", "c"].map(id => ({ provider: "p", id }));
    let idle = true;
    const entries = [];
    const ctx = { model: models[0], isIdle: () => idle, sessionManager: { getEntries: () => [...entries] }, modelRegistry: { find: (p, id) => models.find(m => m.provider === p && m.id === id) } };
    const record = m => entries.push({ type: "model_change", id: `entry-${entries.length}`, provider: m.provider, modelId: m.id });
    const emit = async (event, value = {}) => { for (const fn of handlers.get(event) ?? []) await fn(value, ctx); };
    let sets = 0;
    const pi = {
        on: (event, fn) => { const list = handlers.get(event) ?? []; list.push(fn); handlers.set(event, list); return () => {}; },
        getThinkingLevel: () => "off",
        setModel: async m => { sets++; const old = ctx.model; ctx.model = m; record(m); if (old !== m) await emit("model_select", { model: m }); return true; },
    };
    const bridge = installNativePiBridge(pi, f.control, { interval: 100000 });
    t.after(() => bridge.close());
    const command = (id, commandId) => writeFileSync(f.control.path("command"), JSON.stringify({ v: 1, paneId: 7, instanceId: f.control.instanceId, baseSequence: f.state().sequence, commandId, provider: "p", id }));
    return { ...f, bridge, ctx, emit, command, models, record, setIdle: value => { idle = value; }, sets: () => sets };
}

test("idle selection including same-model repetition is explicitly acknowledged without settings writes", async t => {
    const f = bridgeFixture(t);
    await f.emit("session_start");
    f.command("b", "one"); await f.bridge.tick();
    assert.equal(f.ctx.model.id, "b"); assert.equal(f.state().status, "adopted");
    f.command("b", "two"); await f.bridge.tick();
    assert.equal(f.state().commandId, "two"); assert.equal(f.state().status, "adopted");
    assert.equal(f.sets(), 2);
});

test("sidebar waits for full settlement, newest command wins; native operation invalidates an unseen or queued command", async t => {
    const f = bridgeFixture(t);
    await f.emit("session_start");
    f.setIdle(false); await f.emit("agent_start");
    f.command("b", "one"); await f.bridge.tick();
    assert.equal(f.state().status, "waiting"); assert.equal(f.ctx.model.id, "a");
    f.command("c", "two"); await f.bridge.tick();
    f.setIdle(true); await f.emit("agent_settled");
    assert.equal(f.ctx.model.id, "c"); assert.equal(f.state().commandId, "two");
    f.setIdle(false); await f.emit("agent_start");
    f.command("b", "three"); await f.bridge.tick();
    f.ctx.model = f.models[0]; f.record(f.models[0]); await f.emit("model_select", { model: f.models[0] });
    f.setIdle(true); await f.emit("agent_settled");
    assert.equal(f.ctx.model.id, "a");
    f.command("b", "four"); // Native C arrives before the file poll reads B.
    f.ctx.model = f.models[2]; f.record(f.models[2]); await f.emit("model_select", { model: f.models[2] });
    await f.bridge.tick();
    assert.equal(f.ctx.model.id, "c"); assert.equal(f.state().status, "superseded");
});

test("same-model native journal commit invalidates pending and unpolled commands without model_select", async t => {
    const f = bridgeFixture(t);
    await f.emit("session_start");
    f.setIdle(false); await f.emit("agent_start");
    f.command("b", "queued"); await f.bridge.tick();
    f.record(f.models[0]); // Native successful reselect of A emits no model_select.
    f.setIdle(true); await f.emit("agent_settled");
    assert.equal(f.ctx.model.id, "a"); assert.equal(f.sets(), 0);
    f.command("b", "unpolled");
    f.record(f.models[0]);
    await f.bridge.tick();
    assert.equal(f.state().status, "superseded"); assert.equal(f.sets(), 0);
    await f.emit("session_start"); // Existing journal is a baseline, not a fresh action.
    f.command("b", "after-reload"); await f.bridge.tick();
    assert.equal(f.ctx.model.id, "b"); assert.equal(f.state().status, "adopted");
});
