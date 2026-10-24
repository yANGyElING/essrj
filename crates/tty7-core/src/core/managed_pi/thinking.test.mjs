import assert from "node:assert/strict";
import test from "node:test";
import { createThinkingResolver } from "./thinking.mjs";
import { loadSdk } from "./sdk.mjs";

const sdkPath = process.env.TTY7_TEST_PI_SDK;
test("offline exact catalog, conflict signatures and template projection never import route/auth/capacity", { skip: !sdkPath }, async () => {
    const { ai } = await loadSdk(sdkPath);
    const resolve = createThinkingResolver(ai);
    let capability = resolve({ api: "openai-responses", builtin: "openai" }, "gpt-5");
    assert.equal(capability.source, "auto-catalog");
    assert.deepEqual(capability.supported, ["minimal", "low", "medium", "high"]);
    assert.equal(resolve({ api: "openai-responses" }, "unknown").fields.reasoning, false);
    const provider = { api: "anthropic-messages", thinkingOverrides: { relay: { mode: "template", provider: "anthropic", model: "claude-sonnet-4-5", api: "anthropic_messages" } } };
    capability = resolve(provider, "relay");
    assert.equal(capability.fields.reasoning, true);
    for (const field of ["id", "provider", "baseUrl", "apiKey", "headers", "contextWindow", "maxTokens"]) assert.equal(capability.fields[field], undefined);
    const base = { id: "same", api: "openai-completions", reasoning: true };
    const conflict = createThinkingResolver(ai, { first: { same: { ...base, thinkingLevelMap: { off: null } } }, second: { same: base } });
    assert.equal(conflict({ api: base.api }, "same").source, "auto-conflict");
    assert.deepEqual(conflict({ api: base.api }, "same").supported, ["off"]);
    const equal = createThinkingResolver(ai, { first: { same: base }, second: { same: base } });
    assert.equal(equal({ api: base.api }, "same").source, "auto-catalog");
});

test("projected catalog thinking wire matches real SDK adapter at original identity across every unique Chat contract", { skip: !sdkPath }, async () => {
    const { ai, adapters } = await loadSdk(sdkPath);
    const resolve = createThinkingResolver(ai);
    const seen = new Set();
    const fields = ["reasoning_effort", "reasoning", "thinking", "enable_thinking", "chat_template_kwargs", "chat_template_args", "thinking_token_budget", "thinking_budget", "thinking_budget_tokens"];
    const capture = async (model, level) => {
        let payload;
        const result = await adapters[model.api].streamSimple(model, { messages: [{ role: "user", content: "wire contract", timestamp: 1 }] }, {
            apiKey: "fictional", reasoning: level === "off" ? undefined : level,
            fetch: () => { throw new Error("test must stop before network"); },
            onPayload: body => { payload = Object.fromEntries(fields.filter(field => body[field] !== undefined).map(field => [field, body[field]])); throw new Error("captured"); },
        }).result();
        assert.ok(payload, `${model.provider}/${model.id}: ${result.errorMessage}`);
        return payload;
    };
    for (const [provider, models] of Object.entries(ai.thinkingCatalog)) {
        for (const model of Object.values(models)) {
            if (model.api !== "openai-completions" || !model.reasoning) continue;
            const capability = resolve({ api: model.api, thinkingOverrides: { relay: { mode: "template", provider, model: model.id, api: "open_ai_chat" } } }, "relay");
            const signature = JSON.stringify(capability.fields);
            if (seen.has(signature)) continue;
            seen.add(signature);
            const projected = { ...model, ...capability.fields, provider: "tty7-fixture", id: "relay", baseUrl: "http://127.0.0.1:1/v1" };
            for (const level of ["off", "high"]) {
                if (!capability.supported.includes(level)) continue;
                const wire = await capture(projected, level);
                assert.deepEqual(wire, await capture(model, level), `${provider}/${model.id} ${level}`);
                if (level !== "off") {
                    const off = await capture(projected, "off");
                    assert.notDeepEqual(wire, off, `${provider}/${model.id} declares ${level} without a wire control`);
                }
            }
        }
    }
    assert.ok(seen.size > 10);
});

test("catalog reasoning without wire control is Off-only; boolean Baseten template preserves map and sends toggle", { skip: !sdkPath }, async () => {
    const { ai, adapters } = await loadSdk(sdkPath);
    const resolve = createThinkingResolver(ai);
    const capture = async (fields, level) => {
        let payload;
        await adapters["openai-completions"].streamSimple({
            id: "relay", provider: "tty7-fixture", api: "openai-completions", baseUrl: "http://127.0.0.1:1/v1",
            input: ["text"], contextWindow: 200000, maxTokens: 16000, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }, ...fields,
        }, { messages: [{ role: "user", content: "wire", timestamp: 1 }] }, {
            apiKey: "fictional", reasoning: level === "off" ? undefined : level,
            fetch: () => { throw new Error("network forbidden"); },
            onPayload: body => { payload = body; throw new Error("captured"); },
        }).result();
        assert.ok(payload);
        return payload;
    };
    for (const id of ["workers-ai/@cf/google/gemma-4-26b-a4b-it", "workers-ai/@cf/moonshotai/kimi-k2.7-code"]) {
        const capability = resolve({ api: "openai-completions" }, id);
        assert.equal(capability.source, "auto-catalog");
        assert.deepEqual(capability.supported, ["off"]);
        assert.equal(capability.fields.reasoning, false);
        const body = await capture(capability.fields, "off");
        for (const key of ["reasoning_effort", "reasoning", "thinking", "enable_thinking", "chat_template_args", "chat_template_kwargs"]) assert.equal(body[key], undefined);
    }
    // The Baseten boolean template model is picked from the installed SDK's
    // live catalog: Pi renames and retires catalog entries between releases,
    // and a template that names a retired model must fail closed, not be
    // asserted as a working toggle.
    const baseten = Object.values(ai.thinkingCatalog.baseten ?? {});
    const template = baseten.find(model => model.compat?.chatTemplateArgs?.enable_thinking
        && model.thinkingLevelMap);
    assert.ok(template, "the installed SDK catalog has no Baseten boolean template model");
    const capability = resolve({ api: "openai-completions", thinkingOverrides: { relay: { mode: "template", provider: "baseten", model: template.id, api: "open_ai_chat" } } }, "relay");
    // "toggle only" means the boolean template is the only wire control. A
    // catalog entry that also supports reasoning effort exposes more levels;
    // both shapes must keep the template's boolean toggle on the wire.
    const effort = template.compat?.supportsReasoningEffort === true;
    assert.deepEqual(capability.supported, effort ? ["off", "high", "max"] : ["off", "high"]);
    assert.equal(capability.toggleOnly, !effort);
    const original = template;
    assert.deepEqual(capability.fields.thinkingLevelMap, original.thinkingLevelMap);
    assert.deepEqual((await capture(capability.fields, "off")).chat_template_args, { enable_thinking: false });
    assert.deepEqual((await capture(capability.fields, "high")).chat_template_args, { enable_thinking: true });
});

test("custom openai-completions relay of an uncataloged model keeps the effort selector usable", () => {
    const resolve = createThinkingResolver({ getSupportedThinkingLevels: (fields) => fields.reasoning ? ["off", "minimal", "low", "medium", "high"] : ["off"] });
    const capability = resolve({ api: "openai-completions", builtin: null }, "zcode/GLM-5.3");
    assert.equal(capability.source, "auto-relay");
    assert.deepEqual(capability.supported, ["off", "minimal", "low", "medium", "high"]);
    assert.equal(capability.toggleOnly, false);
    // Builtins and other APIs still fail closed to Off-only.
    assert.deepEqual(resolve({ api: "openai-completions", builtin: "zai" }, "zcode/GLM-5.3").supported, ["off"]);
    assert.deepEqual(resolve({ api: "openai-responses", builtin: null }, "zcode/GLM-5.3").supported, ["off"]);
    assert.deepEqual(resolve({ api: "anthropic-messages", builtin: null }, "zcode/GLM-5.3").supported, ["off"]);
});

test("invalid explicit declarations fail closed; finite profiles have fixed maps and toggles", { skip: !sdkPath }, async () => {
    const { ai } = await loadSdk(sdkPath);
    const resolve = createThinkingResolver(ai);
    const evaluate = (declaration, api = "openai-completions") => resolve({ api, thinkingOverrides: { relay: declaration } }, "relay");
    for (const declaration of [null, { mode: "auto" }, { mode: "disabled", endpoint: "forbidden" },
        { mode: "custom", profile: "chat", levels: ["off", "nonsense"] },
        { mode: "custom", profile: "chat", levels: ["off", "high", "high"] },
        { mode: "custom", profile: "zai", levels: ["off", "low"] },
        { mode: "custom", profile: "responses", levels: ["off", "high"] },
        { mode: "template", provider: "openai", model: "gpt-5", api: "open_ai_chat" }]) assert.throws(() => evaluate(declaration), /invalid-thinking-declaration/);
    for (const profile of ["zai", "qwen", "deep_seek"]) {
        const result = evaluate({ mode: "custom", profile, levels: ["off", "high"] });
        assert.deepEqual(result.supported, ["off", "high"]);
        assert.equal(result.toggleOnly, true);
        assert.equal(ai.clampThinkingLevel(result.fields, "low"), "high");
    }
    const result = evaluate({ mode: "custom", profile: "chat", levels: ["off", "high", "max"] });
    assert.deepEqual(result.supported, ["off", "high", "max"]);
    assert.equal(result.fields.thinkingLevelMap.max, "max");
    assert.equal(result.fields.thinkingLevelMap.low, null);
});
