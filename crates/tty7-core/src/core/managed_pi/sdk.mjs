import { createRequire } from "node:module";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { ManagedError } from "./control.mjs";

// The lowest Pi release whose public surface this launcher was written
// against. Newer 1.x releases are accepted; see supportedSdkVersion.
export const MIN_SDK_VERSION = "1.2.0";

// Public coding-agent entry points the launcher composes. Every one of them
// is checked after load, so an SDK that renames or drops one fails with
// "unsupported-sdk-capabilities" instead of a version-shaped message.
export const REQUIRED_SDK_EXPORTS = [
    "createAgentSessionRuntime",
    "createAgentSessionServices",
    "createAgentSessionFromServices",
    "InteractiveMode",
    "SettingsManager",
    "initTheme",
    "runPrintMode",
    "parseArgs",
    "getAgentDir",
    "SessionManager",
    "ProjectTrustStore",
    "ModelRuntime",
    "createCodemodeExtension",
    "createMcpExtension",
    "createToolSearchExtension",
    "hasTrustRequiringProjectResources",
    "CONFIG_DIR_NAME",
];

// Accept any 1.x release at or above the minimum, and any 2.x release: Pi's
// public API is what this launcher depends on, and the capability checks are
// the real guard. A pre-1.0 release predates the public entry points.
export function supportedSdkVersion(version) {
    const match = /^(\d+)\.(\d+)\.(\d+)/.exec(String(version ?? ""));
    if (!match) return false;
    const major = Number(match[1]);
    const minor = Number(match[2]);
    const patch = Number(match[3]);
    if (major >= 2) return true;
    if (major !== 1) return false;
    if (minor > 2) return true;
    if (minor < 2) return false;
    return patch >= 0;
}

// undici is a CommonJS package with a root entry point, so it cannot be
// loaded through the ESM dist/ path helper above. Resolve it the way Node
// itself would, from the installed Pi package directory.
function loadUndici(root) {
    try {
        const require = createRequire(join(root, "package.json"));
        return require("undici");
    } catch {
        return undefined;
    }
}

export async function loadSdk(packageDir) {
    const root = resolve(packageDir);
    const metadata = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
    if (metadata.name !== "@earendil-works/pi-coding-agent") {
        throw new ManagedError("unsupported-sdk-package");
    }
    // The pin is a supported range, not one exact build: Pi ships breaking
    // public-API changes, and the launcher must keep working after the user
    // upgrades Pi. What the launcher actually depends on is the public surface
    // below, which is checked by capability after loading — an SDK that removes
    // one of them fails with a precise code instead of a version string.
    if (!supportedSdkVersion(metadata.version)) {
        throw new ManagedError(`unsupported-sdk-version-requires-at-least-${MIN_SDK_VERSION}`);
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
    for (const name of REQUIRED_SDK_EXPORTS) {
        if (!sdk[name]) throw new ManagedError("unsupported-sdk-capabilities");
    }
    const tui = await dependency("@earendil-works/pi-tui");
    // undici is Pi's own HTTP stack dependency. It is loaded only when a proxy
    // setting must be applied, so a Pi install without it still runs unmanaged.
    const undici = loadUndici(root);
    return { sdk, ai: { ...ai, ...estimate, thinkingCatalog: MODELS }, adapters, tui, undici, version: metadata.version };
}
