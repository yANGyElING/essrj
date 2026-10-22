#!/usr/bin/env node
import { resolve } from "node:path";
import { readFileSync } from "node:fs";
import { createInterface } from "node:readline/promises";
import { pathToFileURL } from "node:url";
import { Control, ManagedError, createIsolatedSettings } from "./control.mjs";
import { createManagedRuntimeFactory } from "./runtime.mjs";
import { loadSdk } from "./sdk.mjs";

// A saved `httpProxy` setting is a user configuration, not a policy violation:
// Pi's own client applies it, so managed Pi must too. The proxy is applied to
// the process environment and to Pi's HTTP stack (undici, Pi's own
// dependency) before any request is made. Requests still go through the
// managed dispatch gate, which rewrites authentication headers and rejects
// redirects, so the proxy never becomes a credential-forwarding path.
export function applyHttpProxy(httpProxy, undici) {
    const proxy = typeof httpProxy === "string" ? httpProxy.trim() : "";
    if (!proxy) return false;
    process.env.HTTP_PROXY ??= proxy;
    process.env.HTTPS_PROXY ??= proxy;
    if (!undici || typeof undici.EnvHttpProxyAgent !== "function") return false;
    const dispatcher = new undici.EnvHttpProxyAgent({ allowH2: false, proxyTunnel: true });
    undici.setGlobalDispatcher(dispatcher);
    // Keep fetch and the dispatcher on the same undici implementation: Node's
    // bundled fetch and npm undici disagree about compressed responses.
    if (typeof undici.install === "function") undici.install();
    return true;
}

export function parseManagedArgs(argv) {
    const managed = {};
    let index = 0;
    const names = { "--tty7-pane": "paneId", "--tty7-control-dir": "controlDir", "--tty7-sdk": "sdkPath" };
    while (index < argv.length && names[argv[index]]) {
        const name = names[argv[index++]];
        if (managed[name] !== undefined || !argv[index] || argv[index].startsWith("--")) throw new ManagedError("invalid-launch-arguments");
        managed[name] = argv[index++];
    }
    if (!managed.paneId || !managed.controlDir || !managed.sdkPath) throw new ManagedError("missing-managed-launch-arguments");
    return { ...managed, args: argv.slice(index) };
}

export function validateManagedArgs(parsed) {
    if (parsed.diagnostics.length) throw new ManagedError("invalid-pi-arguments");
    // tty7's pane-local selection is authoritative. CLI model/auth overrides would bypass it.
    for (const name of ["provider", "model", "models", "apiKey", "mode", "export", "listModels"]) {
        if (parsed[name] !== undefined) throw new ManagedError(`unsupported-argument-${name}`);
    }
    if (parsed.fork && (parsed.session || parsed.continue || parsed.resume || parsed.noSession)) throw new ManagedError("conflicting-session-arguments");
    if (parsed.sessionId && (parsed.session || parsed.continue || parsed.resume)) throw new ManagedError("conflicting-session-arguments");
    if (parsed.name !== undefined && !parsed.name.trim()) throw new ManagedError("invalid-session-name");
}

async function pipedStdin() {
    if (process.stdin.isTTY) return undefined;
    let text = "";
    for await (const chunk of process.stdin) text += chunk;
    return text.trim() || undefined;
}

export async function resolveProjectTrust({ sdk, cwd, store, trustOverride, defaultProjectTrust, extensionsResult, context }) {
    if (trustOverride !== undefined) return trustOverride;
    if (!sdk.hasTrustRequiringProjectResources(cwd)) return true;
    // Loaded personal/explicit extensions only: DefaultResourceLoader invokes us before
    // project resources load. These handler maps are part of public LoadExtensionsResult.
    for (const extension of extensionsResult.extensions) {
        for (const handler of extension.handlers.get("project_trust") ?? []) {
            let result;
            try { result = await handler({ type: "project_trust", cwd }, context); }
            catch { continue; }
            if (result?.trusted === "yes" || result?.trusted === "no") {
                const trusted = result.trusted === "yes";
                if (result.remember) store.set(cwd, trusted);
                return trusted;
            }
        }
    }
    const saved = store.get(cwd);
    if (saved !== null) return saved;
    if (defaultProjectTrust === "always") return true;
    if (defaultProjectTrust === "never" || !context.hasUI) return false;
    const selected = await context.ui.select(`Trust project folder? ${cwd}`, ["Trust (this session only)", "Do not trust"]);
    return selected === "Trust (this session only)";
}

export async function createSessionManager(sdk, parsed, cwd, sessionDir) {
    if (parsed.noSession) return sdk.SessionManager.inMemory(cwd, parsed.sessionId ? { id: parsed.sessionId } : undefined);
    const lookup = async (arg) => {
        if (arg.includes("/") || arg.includes("\\") || arg.endsWith(".jsonl")) return resolve(cwd, arg);
        const sessions = await sdk.SessionManager.list(cwd, sessionDir);
        const matches = sessions.filter((session) => session.id === arg || session.id.startsWith(arg));
        if (matches.length !== 1) throw new ManagedError("session-id-missing-or-ambiguous");
        return matches[0].path;
    };
    if (parsed.resume) {
        if (!process.stdin.isTTY || !process.stdout.isTTY) throw new ManagedError("resume-picker-requires-terminal-use-session-path");
        const sessions = await sdk.SessionManager.list(cwd, sessionDir);
        const labels = sessions.map((session) => `${session.name || session.firstMessage || session.id} [${session.id}]`);
        const selected = await startupTrustContext(cwd, true).ui.select("Resume session", labels);
        const index = labels.indexOf(selected);
        if (index < 0) throw new ManagedError("resume-cancelled");
        return sdk.SessionManager.open(sessions[index].path, sessionDir);
    }
    if (parsed.fork) return sdk.SessionManager.forkFrom(await lookup(parsed.fork), cwd, sessionDir, parsed.sessionId ? { id: parsed.sessionId } : undefined);
    if (parsed.session) return sdk.SessionManager.open(await lookup(parsed.session), sessionDir);
    if (parsed.continue) return sdk.SessionManager.continueRecent(cwd, sessionDir);
    if (parsed.sessionId) {
        const path = sdk.SessionManager.findById(cwd, parsed.sessionId, sessionDir);
        return path ? sdk.SessionManager.open(path, sessionDir) : sdk.SessionManager.create(cwd, sessionDir, { id: parsed.sessionId });
    }
    return sdk.SessionManager.create(cwd, sessionDir);
}

function startupTrustContext(cwd, interactive) {
    const ask = async (prompt) => {
        if (!interactive) return undefined;
        const rl = createInterface({ input: process.stdin, output: process.stderr });
        try { return await rl.question(`${prompt} `); }
        finally { rl.close(); }
    };
    return {
        cwd, mode: interactive ? "tui" : "print", hasUI: interactive,
        ui: {
            select: async (title, choices) => {
                const answer = await ask(`${title}\n${choices.map((choice, i) => `${i + 1}. ${choice}`).join("\n")}\nChoice (default deny):`);
                return choices[Number(answer) - 1];
            },
            confirm: async (title, message) => /^(y|yes)$/i.test(await ask(`${title} ${message} [y/N]`) ?? ""),
            input: async (title) => ask(title),
            notify: () => {},
        },
    };
}

export async function launch(argv = process.argv.slice(2)) {
    const options = parseManagedArgs(argv);
    const loaded = await loadSdk(options.sdkPath);
    const { sdk, ai, adapters, tui } = loaded;
    // Management may mutate shared configuration. It belongs to the original executable.
    if (["install", "remove", "uninstall", "update", "list", "config", "auth", "mcp"].includes(options.args[0])) {
        throw new ManagedError("management-command-use-original-pi");
    }
    process.env.TTY7_MANAGED_PI = "1";
    const parsed = sdk.parseArgs(options.args);
    if (parsed.version) { console.log(`tty7 managed Pi / ${sdk.VERSION}`); return; }
    if (parsed.help) {
        console.log(`tty7 managed Pi: pane-local model and shared provider policy; Pi ${loaded.version} (1.2.0 or newer).`);
        console.log("Model/API-key/mode/export/list-models overrides are rejected. See managed_pi/README.md.");
        return;
    }
    validateManagedArgs(parsed);
    if (parsed.offline) process.env.PI_OFFLINE = "1";
    const mode = parsed.print || !process.stdin.isTTY || !process.stdout.isTTY ? "print" : "interactive";
    const cwd = process.cwd();
    const agentDir = sdk.getAgentDir();
    const startupSettings = createIsolatedSettings(sdk, { cwd, agentDir });
    applyHttpProxy(startupSettings.getGlobalSettings().httpProxy, loaded.undici);
    const sessionDir = parsed.sessionDir ?? process.env.PI_CODING_AGENT_SESSION_DIR ?? startupSettings.getSessionDir();
    const sessionManager = await createSessionManager(sdk, parsed, cwd, sessionDir);
    if (parsed.name !== undefined) sessionManager.appendSessionInfo(parsed.name.trim());
    const control = new Control(options);
    const paths = (values) => values?.map((path) => path.startsWith("builtin:") ? path : resolve(cwd, path));
    const resourceOptions = {
        additionalExtensionPaths: paths(parsed.extensions), additionalSkillPaths: paths(parsed.skills),
        additionalPromptTemplatePaths: paths(parsed.promptTemplates), additionalThemePaths: paths(parsed.themes),
        noExtensions: parsed.noExtensions, disabledBuiltinExtensions: parsed.noMcp ? ["mcp"] : undefined,
        noSkills: parsed.noSkills, noPromptTemplates: parsed.noPromptTemplates, noThemes: parsed.noThemes,
        noContextFiles: parsed.noContextFiles, systemPrompt: parsed.systemPrompt,
        appendSystemPrompt: parsed.appendSystemPrompt,
        extensionFactories: [
            { name: "codemode", factory: sdk.createCodemodeExtension(), replaceable: true, builtin: true },
            { name: "tool-search", factory: sdk.createToolSearchExtension(), replaceable: true, builtin: true },
            { name: "mcp", factory: sdk.createMcpExtension({ updateConfig: () => { throw new ManagedError("mcp-config-edit-use-original-pi"); } }), replaceable: true, builtin: true },
        ],
    };
    const factory = createManagedRuntimeFactory({
        sdk, ai, adapters, control, parsed, startupSettings, resourceOptions,
        trust: {
            resolveProjectTrusted: (input) => resolveProjectTrust({ ...input, sdk, store: input.trustStore, context: input.projectTrustContext }),
            store: new sdk.ProjectTrustStore(agentDir),
            context: (targetCwd) => startupTrustContext(targetCwd, mode === "interactive"),
        },
    });
    control.start();
    let runtime;
    try {
        runtime = await sdk.createAgentSessionRuntime(factory, { cwd: sessionManager.getCwd(), agentDir, sessionManager });
        // Do not classify by SDK diagnostic text: extension failures can contain
        // arbitrary bodies/secrets. Compare parsed names to public flag registrations.
        const registeredFlags = new Map();
        for (const extension of runtime.services.resourceLoader.getExtensions().extensions) {
            for (const [name, flag] of extension.flags) registeredFlags.set(name, flag);
        }
        for (const [name, value] of parsed.unknownFlags) {
            const flag = registeredFlags.get(name);
            if (!flag) throw new ManagedError("unknown-pi-option");
            if (flag.type !== "boolean" && typeof value !== "string") throw new ManagedError("extension-option-requires-value");
        }
        const errors = runtime.diagnostics.filter((item) => item.type === "error");
        const extensionErrors = runtime.services.resourceLoader.getExtensions().errors;
        if (errors.length || extensionErrors.length) throw new ManagedError("runtime-resource-load-failed");
        const settings = runtime.services.settingsManager;
        tui.setCapabilityOverrides(settings.getTerminalCapabilityOverrides());
        sdk.initTheme(parsed.useTheme ?? settings.getTheme(), mode === "interactive");
        const stdinContent = await pipedStdin();
        const fileText = parsed.fileArgs.map((path) => {
            const resolved = resolve(cwd, path);
            // Binary/image CLI attachments are not reimplemented. Standard TUI image input
            // and the read tool remain available; @files here are UTF-8 text only.
            const buffer = readFileSync(resolved);
            if (buffer.includes(0) || buffer.length > 1024 * 1024) throw new ManagedError("unsupported-file-attachment");
            return `<file name=${JSON.stringify(path)}>\n${new TextDecoder("utf-8", { fatal: true }).decode(buffer)}\n</file>`;
        }).join("\n");
        const initialMessage = [stdinContent, fileText || undefined, parsed.messages.shift()].filter((value) => value !== undefined).join("\n") || undefined;
        const initialImages = undefined;
        if (mode === "interactive") {
            await new sdk.InteractiveMode(runtime, {
                startupDiagnostics: runtime.diagnostics, initialMessage, initialImages,
                initialMessages: parsed.messages, verbose: parsed.verbose, tuiMode: parsed.tuiMode,
                initialThemeSetting: parsed.useTheme,
                // Do not auto-trust a newly created .pi folder on /reload.
            }).run();
        } else {
            process.exitCode = await sdk.runPrintMode(runtime, { mode: "text", initialMessage, initialImages, messages: parsed.messages });
        }
    } finally {
        try {
            await runtime?.dispose();
        } finally {
            control.close();
        }
        // InteractiveMode owns its terminal/theme cleanup; no private theme module imports.
    }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
    launch().catch((error) => {
        // No raw SDK errors: plugin/server/parser errors can include request payloads or secrets.
        console.error(error instanceof ManagedError ? error.message : "tty7 managed Pi: startup-or-runtime-failed");
        if (error instanceof ManagedError && ["unknown-pi-option", "extension-option-requires-value"].includes(error.code)) {
            console.error("Use --help for supported options; extension options require a loaded, trusted extension.");
        }
        process.exitCode = 1;
    });
}
