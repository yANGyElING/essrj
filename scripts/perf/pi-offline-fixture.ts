/**
 * Deterministic offline provider for exercising the installed Pi CLI/TUI.
 * Load explicitly in a fresh PI_CODING_AGENT_DIR with --no-tools --offline.
 * Does not fetch, inspect credentials, execute tools, or replay private messages.
 * This fixture is not a measurement of model/service latency.
 */
import { createAssistantMessageEventStream } from "@earendil-works/pi-ai";
import type { Api, Model, TranscriptContext, SimpleStreamOptions, AssistantMessage } from "@earendil-works/pi-ai";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

export const providerName = "tty7-performance-offline";
export const modelId = "fixture";
let turn = 0;

export function fixtureLine(round: number, row: number): string {
  const stamp = `${String(round).padStart(5, "0")}/${String(row).padStart(6, "0")}`;
  switch (row % 4) {
    case 0: return `${stamp} synthetic terminal conversation: state publication and ordered input.\n`;
    case 1: return `${stamp} 终端长历史 漢字 日本語 한국어 👩‍💻🙂 ${"长行内容与滚动选择 ".repeat(24)}\n`;
    case 2: return `${stamp} **synthetic status**: completed; \`let value = 42;\`\n`;
    default: return `${stamp} - bounded rows, unchanged text layout, and a current viewport.\n`;
  }
}

export function streamFixture(model: Model<Api>, _context: TranscriptContext, options?: SimpleStreamOptions) {
  const stream = createAssistantMessageEventStream();
  const output: AssistantMessage = {
    role: "assistant", provider: model.provider, model: model.id, api: model.api,
    timestamp: Date.now(), stopReason: "pending", content: [],
    usage: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, totalTokens: 0,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } },
  };
  const round = ++turn;
  void (async () => {
    try {
      // The fixture defines its token as one Unicode code point and charges
      // nothing; supplied conversation content is deliberately not inspected.
      let payload: unknown = { kind: "tty7-local-fixture", round, rows: 512 };
      payload = (await options?.onPayload?.(payload, model)) ?? payload;
      const rows = (payload as { rows?: unknown })?.rows;
      if (!Number.isInteger(rows) || Number(rows) < 1 || Number(rows) > 2048) {
        throw new Error("fixture payload rows must be an integer in 1..2048");
      }
      if (options?.signal?.aborted) throw new Error("fixture cancelled");
      await options?.onResponse?.({ status: 200, headers: { "x-tty7-fixture": "offline-no-http" } }, model);
      stream.push({ type: "start", partial: output });
      output.content.push({ type: "text", text: "" });
      stream.push({ type: "text_start", contentIndex: 0, partial: output });
      const block = output.content[0];
      if (block.type !== "text") throw new Error("fixture text block missing");
      for (let row = 0; row < Number(rows); row += 8) {
        if (options?.signal?.aborted) throw new Error("fixture cancelled");
        let delta = "";
        for (let line = row; line < Math.min(row + 8, Number(rows)); line++) delta += fixtureLine(round, line);
        await options?.onProviderStreamEvent?.({ type: "fixture_delta", round, firstRow: row, rows: Math.min(8, Number(rows) - row) }, model);
        if (options?.signal?.aborted) throw new Error("fixture cancelled");
        block.text += delta;
        output.usage.output += [...delta].length;
        output.usage.totalTokens = output.usage.output;
        stream.push({ type: "text_delta", contentIndex: 0, delta, partial: output });
        await new Promise<void>((resolve, reject) => {
          const signal = options?.signal;
          const cancel = () => { clearTimeout(timer); signal?.removeEventListener("abort", cancel); reject(new Error("fixture cancelled")); };
          const timer = setTimeout(() => { signal?.removeEventListener("abort", cancel); resolve(); }, 8);
          signal?.addEventListener("abort", cancel, { once: true });
          if (signal?.aborted) cancel();
        });
      }
      if (options?.signal?.aborted) throw new Error("fixture cancelled");
      stream.push({ type: "text_end", contentIndex: 0, content: block.text, partial: output });
      output.stopReason = "stop";
      stream.push({ type: "done", reason: "stop", message: output });
      stream.end();
    } catch (error) {
      output.stopReason = options?.signal?.aborted ? "aborted" : "error";
      output.errorMessage = error instanceof Error ? error.message : "offline fixture failed";
      stream.push({ type: "error", reason: output.stopReason, error: output });
      stream.end();
    }
  })();
  return stream;
}

export default function fixture(pi: ExtensionAPI) {
  pi.registerProvider(providerName, {
    api: "tty7-offline-fixture-api", baseUrl: "fixture://local", apiKey: "synthetic-not-a-credential",
    models: [{ id: modelId, name: "tty7 synthetic offline fixture", reasoning: false, input: ["text"],
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }, contextWindow: 1_000_000_000, maxTokens: 1_000_000 }],
    streamSimple: streamFixture,
  });
  pi.registerFlag("tty7-fixture-rounds", { description: "Number of synthetic TUI rounds; 0 disables automatic follow-ups", type: "string", default: "0" });
  let timer: ReturnType<typeof setInterval> | undefined;
  let submitted = 0;
  pi.on("session_start", (_event, ctx) => {
    const rounds = Number(pi.getFlag("tty7-fixture-rounds"));
    if (!Number.isInteger(rounds) || rounds < 0 || rounds > 10000) throw new Error("fixture rounds must be 0..10000");
    if (ctx.mode !== "tui") return;
    ctx.ui.setStatus("tty7-fixture", "PERF_PI_READY: offline synthetic conversation");
    if (rounds === 0) return;
    timer = setInterval(() => {
      if (submitted >= rounds || !ctx.isIdle()) return;
      submitted++;
      pi.sendUserMessage(`Synthetic long-history fixture round ${submitted}.`);
    }, 1500);
  });
  pi.on("session_shutdown", () => { if (timer !== undefined) clearInterval(timer); timer = undefined; });
}
