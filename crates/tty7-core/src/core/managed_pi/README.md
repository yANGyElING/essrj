# tty7 managed Pi

This is a tty7-owned SDK launcher for the **currently installed `@earendil-works/pi-coding-agent`** on Node >=22.19. It uses the exported `InteractiveMode`, not an alternate client. It does not modify the installed Pi package or the system `pi` command.

## Rust integration

Embed and extract **all four** files into one private directory:

- `launcher.mjs` (entry)
- `sdk.mjs`
- `control.mjs`
- `runtime.mjs`

Tests and this README are not runtime assets. Invoke without a shell when possible:

```text
node launcher.mjs --tty7-pane ID --tty7-control-dir DIR --tty7-sdk PACKAGE_DIR [Pi arguments]
```

`PACKAGE_DIR` is the installed package directory containing `package.json` and `dist/index.js`. The launcher checks its name/version; it never silently falls back to an unverified executable. Set `TTY7_MANAGED_PI=1` in the pane environment **before** startup so older tty7 bridge extensions do not compete; the launcher also sets it before resource loading. A previously running ordinary Pi must be reopened.

### v3 control files

Publish each file atomically (private directory/file permissions, same-filesystem rename). The parent Config remains authoritative; these are derived runtime data, not a second configuration store.

```js
// DIR/providers.json
{ v: 3, revision: "config-42", providers: [{
    providerUuid: "11111111-1111-4111-8111-111111111111",
    provider: "tty7-11111111-1111-4111-8111-111111111111",
    revision: "provider-9", enabled: true,
    api: "openai-completions", // or openai-responses / anthropic-messages
    baseUrl: "http://127.0.0.1:9000/v1",
    apiKey: "fictional-example-only",
    contextWindow: 200000, maxOutput: 16000, compressionThreshold: "auto",
    name: "Relay", models: ["a", "b"] // optional: display name + the in-Pi /model catalog
}] }

// DIR/model-7; paneId may be a number or a safe string
{ v: 3, paneId: 7, selectionRevision: "select-12",
  providerUuid: "11111111-1111-4111-8111-111111111111", id: "chosen-model" }
```

`name` and `models` are optional (older snapshots omit them): together they are the in-Pi `/model` catalog, published from the same curation the GUI sidebar menu draws. Each enabled provider with a `models` list is registered as a native Pi provider so `/model` can list and pick it.

### Terminal theme synchronization

Managed Pi is deliberately integrated through the installed SDK's public surface. The launcher initializes Pi's terminal/system theme at startup, while tty7 answers live OSC 10/11/12 palette queries from the active terminal palette. The current public SDK surface does not expose a live TUI theme setter or a terminal-focus callback, so tty7 does not reach into private Pi modules or claim a forced focus-refresh. Pi versions that implement their own terminal palette refresh can follow the live answers; other versions remain startup-synchronized until Pi exposes a supported refresh API.

The terminal side also implements the standard DEC 2031/997 protocol for clients that opt in. That protocol is independent from managed Pi's SDK lifecycle and must not be emulated by private SDK imports.

`maxTokens` is also accepted (and takes precedence over `maxOutput`). Numeric fields must be positive safe integer token counts; strings such as `200k` are the parent's parsing responsibility. `compressionThreshold` is exactly `"auto"` or an absolute integer. Extra fields from `pi_model_payload` are tolerated; enabled records must include a nonempty provider revision. Disabled/invalid records may be the minimal `{provider,providerUuid,enabled:false,revision}`. Deleted providers are absent. Missing/malformed selection or shared files, duplicate UUIDs, disabled/deleted providers, illegal capacity and unsupported API refuse requests rather than choosing a system default.

An optional `instanceId` on selection must equal this process's UUID (available in ACK). Omit it for initial process-independent selection. A selection the process writes itself for an in-session `/model` pick carries `source: "model-command"` and a fresh `selectionRevision`, published under the same lifecycle guard and barriers as a GUI click; a concurrent GUI transaction wins and the pick reverts. **The presence of `DIR/providers.block` refuses every boundary read and final HTTP send** until the parent finishes its Config/publish transaction and removes the barrier. A failed transaction can retain it to fail closed.

The launcher atomically writes `DIR/ack-7`:

```js
{ v: 3, paneId: 7, instanceId: "process-generated-uuid",
  selectionRevision: "select-12", configRevision: "config-42",
  providerUuid: "11111111-1111-4111-8111-111111111111", id: "chosen-model",
  status: "adopted" /* or pending / error */, error: "safe-code-if-error" }
```

ACK contains no credentials, URLs or raw parser/server errors. Adopted means the runtime installed the given selection/configuration version, **not** that a provider accepted a request. UI must match pane, live process instance and both revisions; do not treat `model_select` or same model ID as version confirmation. Captured A summaries/prewarms do not confirm a newer B selection.

## Request and compaction policy

- Pane selection is authoritative. A public SDK virtual model routes ordinary requests/continuations/retries to the current pane UUID/ID. Selection revisions get separate virtual identities so a summary captured on A remains on A if the pane later chooses B. `/model` inside the session lists every published `models` entry: picking one rewrites the pane selection and switches the session to the new virtual identity, exactly like a sidebar click. A pick of a provider this launcher did not publish is not pane-routable and still reverts at the next request boundary.
- SDK routing runs before the physical-model capacity check. The public `Agent.prepareRequest` and session prompt boundary synchronize selection without a polling interval. `fs.watch` is notification-only and is closed on dispose/replacement; correctness always uses boundary reads.
- Each UUID has a fixed provider `stream`/`streamSimple` wrapper. Every ordinary request, direct summary attempt and captured physical-model replay rereads **that request's UUID/ID** and its latest shared parameters. It delegates directly to the concrete builtin API adapter (no recursive provider redispatch).
- Final injected `fetch`, after asynchronous extension payload hooks, rereads configuration and the block barrier again. An intervening version change fails closed with `configuration-changed-before-send`; it does not send stale authentication or silently retry another provider. The next attempt must re-enter the gate. Headers are rewritten using the current key; redirects are rejected to avoid credential forwarding. Managed adapters use SSE and `maxRetries=0`; Pi's outer retries re-enter the gate.
- The output ceiling clamps explicit `maxTokens`, replaced payload output fields and token-based thinking fields. It removes server-side fallback models and rejects background/deferred requests. Context estimates use Pi's exported estimate utility; if estimated context cannot leave the configured output room plus 4096, sending stops. This is a budgeting estimate, not a tokenizer proof or a guarantee that arbitrary gateways enforce advertised limits.
- Native target `T = C - O - 16384` for auto, or the configured positive absolute `T <= C - O - 16384`. Native reserve is `C - T`. Native `enabled` and `keepRecentTokens` remain inherited. A session-local public `SettingsManager.getCompactionSettings` policy resolves this on each read; `applyOverrides` alone is insufficient because save/reload/trust rebuilds settings synchronously. No prototype/global package methods or private `_checkCompaction` methods are modified. When a route becomes blocked, post-response native checks skip new compaction so an already-sent response can settle; every new actual model send still refuses.
- `session_before_compact` remains untouched. Magic Context or another extension may cancel or replace native summaries; tty7 does not claim to set its threshold or disable it.

The SDK adapter uses only the coding-agent public entry and public pi-ai API/util modules. There are **no coding-agent private main/trust/theme/http/file-processor imports**. Public method composition and Pi virtual-routing semantics are version-sensitive, so the launcher uses the **currently installed package** and verifies the public surface it depends on at load time: a missing or renamed entry point fails closed with `unsupported-sdk-capabilities`. The user upgrades Pi on their own schedule, and the launcher keeps working as long as the public entry points it composes still exist.

## Settings, resources and trust

Settings inherit from the existing agent/project files through `SettingsManager.fromStorage`. All settings writes go to a pane-process memory overlay; preferences survive `/reload`, `/new`, `/resume` and `/fork` within that process, and disappear when it exits. The capacity policy never writes shared settings. Project overlays are cwd-scoped.

`DefaultResourceLoader` receives `projectTrusted:false` and resolves trust before project settings/extensions/packages load. Explicit approve/no-approve, personal/explicit extension `project_trust`, saved `ProjectTrustStore` and global default policy are respected. Unknown interactive projects show an explicit session-only allow/deny prompt; noninteractive default ask denies. Runtime replacement re-resolves the target cwd; there is no automatic trust of a newly created `.pi` directory. Standard context files follow Pi's documented non-trust-gated behavior.

Public codemode, tool-search and MCP factories are included as replaceable built-ins; they remain optional via settings/`--no-extensions`/`--no-mcp`. `/mcp` config edits are rejected with instructions to use original Pi; connection/tool functionality remains standard. OAuth stores, session history, trust actions explicitly initiated by the user, and third-party resources may have their own storage; this is **settings isolation, not an OS sandbox or a promise of zero filesystem writes**.

## Startup compatibility

Supported common invocation:

- interactive standard TUI, fullscreen/regular, initial messages, UTF-8 text `@files` up to 1 MiB, piped stdin and `--print`;
- `--continue`, `--session path|unique-project-ID-prefix`, `--session-id`, `--fork`, `--session-dir`, `--no-session`, `--name`;
- `--resume` startup uses a simple numbered session chooser; standard TUI `/resume`, `/new`, `/fork`, `/tree` use `AgentSessionRuntime` and recreate the managed factory;
- thinking, tool selection/exclusion, resource paths/disabling, system prompt/appending, theme/display, approve/no-approve, offline;
- registered extension long flags are validated by the SDK resource services.

Explicitly rejected: CLI provider/model/models/API-key overrides (choose in tty7), JSON/RPC/mode/export/list-models, nonterminal startup resume chooser (use `--session`), binary/image `@files`, and unknown/invalid flags. A saved `httpProxy` setting is honored: the proxy is applied to the process environment and to Pi's own HTTP stack (undici) before the first request, so a managed session reaches the same endpoints an ordinary Pi session would. Images via the standard TUI/read tool are not replaced. Top-level package/config/auth/MCP management commands instruct the user to run the original `pi`, never call its private main or silently modify shared configuration. The internal llama.cpp management extension has no public factory and is not installed by this launcher. This is a bounded compatibility implementation, not complete CLI parity.

## Verification

Run units without Pi; SDK tests skip visibly unless opted in:

```powershell
node --test crates/tty7-core/src/core/managed_pi/managed.test.mjs
$env:TTY7_TEST_PI_SDK='D:/Apps/Scoop/persist/node/npm/global/node_modules/@earendil-works/pi-coding-agent'
node --test crates/tty7-core/src/core/managed_pi/*.test.mjs
```

All test configuration/keys are temporary and fictional. Actual protocol tests use local HTTP SSE endpoints, not real vendors. Covered:

- all three wire APIs, real payload output limits and authentication;
- same-ID shared parameter revisions; disabled/deleted/barrier denial and safe ACK;
- normal → actual tool execution → continuation switch without polling, another pane retaining its model;
- in-Pi `/model` adoption of a catalog model: selection rewrite with `source: "model-command"`, ACK, virtual-model switch, foreign picks and busy-pane reversion;
- actual native threshold summary and extension cancellation; outer summary retry preserving captured A while pane chooses B, latest A key, disabled A preventing retry;
- physical captured prewarm-style replay gate, explicit output clamp, no A→B misdelivery;
- in-flight request completion after disable, next request denial;
- settings setter/save/reload/trust policy, no shared settings write, runtime new/fork/resume;
- standard `InteractiveMode.init()` using an injected terminal; actual launcher print/continue/session/fork and fail-closed unsupported/missing control;
- untrusted project extension not loaded and personal trust owner honored.

**Not claimed:** real native-window keyboard/mouse/layout verification; arbitrary Pi versions/providers/gateways; two OS windows/three real PTYs; live Magic Context database/provider integration; actual timer-driven `CacheWarmer` scheduling (the same physical replay send path is tested, not its timer/economics); live MCP server/OAuth or codemode VM execution. These need separate integration acceptance. Independently fetched model calls or child/subagent processes started by third-party tools/extensions do not automatically use this provider policy. A plugin using the same managed provider does pass the same gate.
