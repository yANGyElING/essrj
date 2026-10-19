import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { ManagedError } from "./control.mjs";

export async function loadSdk(packageDir) {
    const root = resolve(packageDir);
    const metadata = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
    if (metadata.name !== "@earendil-works/pi-coding-agent" || metadata.version !== "1.1.0") {
        throw new ManagedError("unsupported-sdk-version-requires-1.1.0");
    }
    const internal = (path) => import(pathToFileURL(join(root, "dist", path)).href);
    const dependency = (specifier) => {
        const parts = specifier.split("/");
        const name = parts.slice(0, 2).join("/");
        const path = parts.slice(2).join("/") || "index";
        let parent = root;
        while (!existsSync(join(parent, "node_modules", name, "package.json"))) {
            const next = dirname(parent);
            if (next === parent) throw new ManagedError("sdk-dependency-unavailable");
            parent = next;
        }
        return import(pathToFileURL(join(parent, "node_modules", name, "dist", `${path}.js`)).href);
    };
    const sdk = await internal("index.js");
    const ai = await dependency("@earendil-works/pi-ai");
    const estimate = await dependency("@earendil-works/pi-ai/utils/estimate");
    const { MODELS } = await dependency("@earendil-works/pi-ai/models.generated");
    const adapters = Object.fromEntries(await Promise.all(
        ["openai-completions", "openai-responses", "anthropic-messages"].map(async (api) => [api, await dependency(`@earendil-works/pi-ai/api/${api}`)]),
    ));
    for (const name of ["createAgentSessionRuntime", "createAgentSessionServices", "createAgentSessionFromServices", "InteractiveMode", "SettingsManager"]) {
        if (!sdk[name]) throw new ManagedError("unsupported-sdk-capabilities");
    }
    const tui = await dependency("@earendil-works/pi-tui");
    return { sdk, ai: { ...ai, ...estimate, thinkingCatalog: MODELS }, adapters, tui };
}
