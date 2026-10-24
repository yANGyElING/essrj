import { ManagedError } from "./control.mjs";

export const THINKING_LEVELS = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
const API_FORMATS = { open_ai_chat: "openai-completions", open_ai_responses: "openai-responses", anthropic_messages: "anthropic-messages" };
const PROFILES = {
    responses: { api: "openai-responses" },
    chat: { api: "openai-completions", compat: { thinkingFormat: "openai", supportsReasoningEffort: true } },
    open_router: { api: "openai-completions", compat: { thinkingFormat: "openrouter", supportsReasoningEffort: true } },
    zai: { api: "openai-completions", toggle: true, compat: { thinkingFormat: "zai", supportsReasoningEffort: false } },
    qwen: { api: "openai-completions", toggle: true, compat: { thinkingFormat: "qwen", supportsReasoningEffort: false } },
    deep_seek: { api: "openai-completions", toggle: true, compat: { thinkingFormat: "deepseek", supportsReasoningEffort: false } },
    anthropic_budget: { api: "anthropic-messages", compat: { forceAdaptiveThinking: false } },
    anthropic_adaptive: { api: "anthropic-messages", compat: { forceAdaptiveThinking: true } },
};
const COMPAT_FIELDS = ["thinkingFormat", "supportsReasoningEffort", "chatTemplateKwargs", "chatTemplateArgs", "thinkingTokenBudgetField", "supportsThinkingTokenBudget", "forceAdaptiveThinking", "supportsMidConvoEffort"];
const BUILTINS = { openai: "openai", anthropic: "anthropic", deepseek: "deepseek", zhipu: "zai", kimi: "moonshotai" };

function invalid() { throw new ManagedError("invalid-thinking-declaration"); }
function exactKeys(value, keys) {
    return value && typeof value === "object" && !Array.isArray(value)
        && Object.keys(value).every(key => keys.includes(key));
}
function project(model) {
    const compat = {};
    for (const key of COMPAT_FIELDS) {
        if (model.compat?.[key] !== undefined) compat[key] = structuredClone(model.compat[key]);
    }
    if (model.api === "openai-completions") {
        // Pi 1.2.0 detects omitted thinking compat from the ORIGINAL catalog identity.
        // Freeze only that wire contract before replacing provider/URL with the pane route.
        const provider = model.provider;
        const url = model.baseUrl ?? "";
        const zai = ["zai", "zai-coding-cn"].includes(provider) || url.includes("api.z.ai") || url.includes("open.bigmodel.cn");
        const together = provider === "together" || url.includes("api.together.ai") || url.includes("api.together.xyz");
        const antLing = provider === "ant-ling" || url.includes("api.ant-ling.com");
        const deepSeek = provider === "deepseek" || url.toLowerCase().includes("deepseek.com");
        const openRouter = provider === "openrouter" || url.includes("openrouter.ai");
        compat.thinkingFormat ??= deepSeek ? "deepseek" : zai ? "zai" : together ? "together" : antLing ? "ant-ling" : openRouter ? "openrouter" : "openai";
        compat.supportsReasoningEffort ??= !(zai || together || antLing || provider === "xai" || url.includes("api.x.ai")
            || ["moonshotai", "moonshotai-cn"].includes(provider) || url.includes("api.moonshot.")
            || provider === "cloudflare-ai-gateway" || url.includes("gateway.ai.cloudflare.com")
            || provider === "nvidia" || url.includes("integrate.api.nvidia.com"));
    }
    return {
        reasoning: model.reasoning === true,
        ...(model.thinkingLevelMap !== undefined ? { thinkingLevelMap: structuredClone(model.thinkingLevelMap) } : {}),
        ...(Object.keys(compat).length ? { compat } : {}),
    };
}
function stable(value) {
    if (Array.isArray(value)) return value.map(stable);
    if (value && typeof value === "object") return Object.fromEntries(Object.keys(value).sort().map(key => [key, stable(value[key])]));
    return value;
}
function chatControl(fields, api) {
    if (api !== "openai-completions" || !fields.reasoning) return { controllable: true, toggle: false };
    const compat = fields.compat ?? {};
    const format = compat.thinkingFormat;
    const template = format === "baseten" ? compat.chatTemplateArgs : format === "chat-template" ? compat.chatTemplateKwargs : undefined;
    const variables = Object.values(template ?? {}).filter(value => value && typeof value === "object").map(value => value.$var);
    const templateToggle = variables.includes("thinking.enabled");
    const budget = !!compat.thinkingTokenBudgetField || compat.supportsThinkingTokenBudget === true || variables.includes("thinking.budget");
    const effort = compat.supportsReasoningEffort === true && !["chat-template", "qwen-chat-template"].includes(format)
        || variables.includes("thinking.effort");
    const toggle = templateToggle || ["zai", "qwen", "deepseek", "qwen-chat-template", "together"].includes(format);
    const mapped = ["openrouter", "string-thinking", "ant-ling"].includes(format);
    return { controllable: budget || effort || toggle || mapped, toggle: toggle && !budget && !effort };
}
function restrictedMap(levels, adaptive = false) {
    return Object.fromEntries(THINKING_LEVELS.map(level => [level, !levels.includes(level) ? null
        : adaptive && level === "minimal" ? "low" : level === "off" ? "none" : level]));
}

export function createThinkingResolver(ai, catalog = ai.thinkingCatalog ?? {}) {
    const models = Object.entries(catalog).flatMap(([provider, entries]) => Object.values(entries).map(model => ({ ...model, provider })));
    return (provider, id) => {
        const overrides = provider.thinkingOverrides ?? {};
        if (!exactKeys(overrides, Object.keys(overrides))) invalid();
        const declaration = Object.hasOwn(overrides, id) ? overrides[id] : undefined;
        let fields = { reasoning: false };
        let source = "auto-unknown";
        if (declaration !== undefined) {
            if (declaration?.mode === "disabled" && exactKeys(declaration, ["mode"])) source = "disabled";
            else if (declaration?.mode === "template" && exactKeys(declaration, ["mode", "provider", "model", "api"])) {
                if (API_FORMATS[declaration.api] !== provider.api) invalid();
                const model = models.find(model => model.provider === declaration.provider && model.id === declaration.model && model.api === provider.api);
                if (!model) invalid();
                fields = project(model); source = "template";
            } else if (declaration?.mode === "custom" && exactKeys(declaration, ["mode", "profile", "levels"])) {
                const profile = PROFILES[declaration.profile];
                const levels = declaration.levels;
                if (!profile || profile.api !== provider.api || !Array.isArray(levels) || levels.length < 2
                    || !levels.includes("off") || new Set(levels).size !== levels.length || levels.some(level => !THINKING_LEVELS.includes(level))
                    || (profile.toggle && (levels.length !== 2 || !levels.includes("high")))) invalid();
                fields = { reasoning: true, thinkingLevelMap: restrictedMap(levels, declaration.profile === "anthropic_adaptive"), ...(profile.compat ? { compat: profile.compat } : {}) };
                source = "custom";
            } else invalid();
        } else {
            const origin = BUILTINS[provider.builtin];
            const matches = models.filter(model => model.id === id && model.api === provider.api && (!origin || model.provider === origin));
            const signatures = new Set(matches.map(model => JSON.stringify(stable(project(model)))));
            if (matches.length && signatures.size === 1) {
                fields = project(matches[0]); source = "auto-catalog";
            } else if (matches.length) source = "auto-conflict";
        }
        // Custom providers relay private or proxied models the shared catalog will
        // never list (e.g. an agent-router "zcode/GLM-5.3"). For those, adopt the plain
        // OpenAI reasoning-effort contract: the GUI selector stays usable, and a wrong
        // guess surfaces as an upstream API error instead of a silently disabled menu.
        if (source === "auto-unknown" && provider.api === "openai-completions" && provider.builtin == null) {
            fields = { reasoning: true, compat: { thinkingFormat: "openai", supportsReasoningEffort: true } };
            source = "auto-relay";
        }
        // reasoning=true alone is not a wire control (e.g. workers-ai's OpenAI
        // adapter with supportsReasoningEffort=false). Off means no control here.
        const control = chatControl(fields, provider.api);
        if (!control.controllable) fields = { ...fields, reasoning: false };
        const toggle = fields.reasoning && control.toggle;
        if (toggle) fields.thinkingLevelMap = { ...restrictedMap(["off", "high"]),
            ...Object.fromEntries(["off", "high"].filter(level => Object.hasOwn(fields.thinkingLevelMap ?? {}, level))
                .map(level => [level, fields.thinkingLevelMap[level]])) };
        const supported = ai.getSupportedThinkingLevels(fields);
        if (!supported.length) invalid();
        return { fields, supported, source, toggleOnly: toggle };
    };
}

export function publicThinking(snapshot, requested = "off", commandRevision) {
    const capability = snapshot.thinking;
    return { supported: capability.supported, requested, effective: capability.clamp(requested), source: capability.source, toggleOnly: capability.toggleOnly,
        ...(commandRevision ? { commandRevision } : {}) };
}
