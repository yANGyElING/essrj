import { NativeControlError } from "./native_pi_control.mjs";
import { capacity, physicalModel, providerId } from "./managed_pi/control.mjs";
import { createManagedDispatch } from "./managed_pi/dispatch.mjs";
import { createThinkingResolver } from "./managed_pi/thinking.mjs";
import { readFileSync, lstatSync } from "node:fs";
import { join } from "node:path";

// Native sessions keep their own compaction/settings. Reuse only the provider
// data, thinking projection and final dispatch guard, never ManagedSession.
export function createNativeProviders(pi, control, ai) {
    const resolveThinking = createThinkingResolver(ai);
    const registered = new Map();
    const shared = () => {
        control.assertCurrent();
        try {
            lstatSync(join(control.directory, "providers.block"));
            throw new NativeControlError("provider-configuration-pending-sync");
        } catch (error) {
            if (error.code !== "ENOENT") throw error instanceof NativeControlError ? error : new NativeControlError("provider-barrier-unavailable");
        }
        let data;
        try {
            const path = join(control.directory, "providers.json");
            if (lstatSync(path).size > 4 * 1024 * 1024) throw new Error();
            data = JSON.parse(readFileSync(path, "utf8"));
        } catch { throw new NativeControlError("provider-snapshot-unavailable"); }
        if (data.v !== 3 || !Array.isArray(data.providers) || typeof data.revision !== "string") throw new NativeControlError("invalid-provider-snapshot");
        return data;
    };
    const read = target => {
        const data = shared();
        const matches = data.providers.filter(p => providerId(p.providerUuid) === target.provider);
        if (matches.length !== 1) throw new NativeControlError("provider-deleted-or-duplicate");
        const provider = matches[0];
        if (!provider.enabled || provider.deleted) throw new NativeControlError("provider-disabled");
        if (provider.provider !== target.provider || !/^[0-9a-f-]{36}$/i.test(provider.providerUuid)
            || typeof provider.revision !== "string" || !provider.revision || !target.id?.trim()
            || !["openai-completions", "openai-responses", "anthropic-messages"].includes(provider.api)
            || typeof provider.apiKey !== "string" || !provider.apiKey.trim()) throw new NativeControlError("invalid-provider");
        let url;
        try { url = new URL(provider.baseUrl); } catch { throw new NativeControlError("invalid-url"); }
        if (!["http:", "https:"].includes(url.protocol) || url.username || url.password || url.search || url.hash) throw new NativeControlError("invalid-url");
        const budget = capacity(provider);
        const resolved = resolveThinking(provider, target.id);
        const thinking = { ...resolved, clamp: level => ai.clampThinkingLevel(resolved.fields, level) };
        const selection = { paneId: control.paneId, providerUuid: provider.providerUuid, id: target.id };
        return { selection, provider, configRevision: provider.revision, thinking, budget, model: physicalModel(provider, target.id, thinking), isCurrent: false };
    };
    const dispatchControl = { directory: control.directory, read, assertCurrent: () => control.assertCurrent(), ack: () => {} };
    const dispatch = createManagedDispatch({ control: dispatchControl, ai, adapters: Object.fromEntries(
        ["openai-completions", "openai-responses", "anthropic-messages"].map(api => [api, ai.getApiProvider(api)])),
        assertActive: () => control.assertCurrent() });
    const refresh = () => {
        // Registration is synchronous during extension load, before native CLI resolves its model.
        const data = shared();
        for (const provider of data.providers) {
            if (provider.enabled !== true || provider.deleted || !Array.isArray(provider.models)) continue;
            const name = providerId(provider.providerUuid);
            if (registered.get(name) === provider.revision) continue;
            const models = provider.models.filter(id => typeof id === "string" && id.trim()).map(id => read({ provider: name, id }).model);
            if (!models.length) continue;
            pi.registerProvider(name, {
                name: provider.name || name, api: `tty7-native-${provider.api}`, baseUrl: provider.baseUrl,
                // Placeholder only: the final gate gets credentials exclusively from the committed snapshot.
                apiKey: ["tty7", "native", "gated"].join("-"), models: models.map(model => ({ ...model, api: `tty7-native-${provider.api}` })),
                streamSimple: (model, context, options) => dispatch({ ...model, api: provider.api }, context, options),
            });
            registered.set(name, provider.revision);
        }
        // Do not restore a stale models.json entry on deletion by unregistering it.
        // Retained catalog entries stay behind the same final gate and fail closed.
    };
    return { refresh, read };
}
