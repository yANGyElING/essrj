import { createRequire } from "node:module";
import * as path from "node:path";
import { buildSessionProjection, type ExtensionAPI, type ExtensionContext } from "@earendil-works/pi-coding-agent";
import { ResumeView, type ResumeChoice } from "./resume-view.js";

const require = createRequire(import.meta.url);
const files = require("./resume-context.cjs") as typeof import("./resume-context.cjs");
const workflow = require("./workflow.cjs");
const supported = new Set(["shape", "build", "hunt"]);

type PendingResume = { directory: string; sessionId: string; confirmed: boolean; resumable: boolean };

export function registerResume(pi: ExtensionAPI, emmaRoot: string) {
  let busy = false;
  let startupConsumed = false;
  let pending: PendingResume | null = null;

  function latestBinding(context: ExtensionContext) {
    try { return workflow.latestSessionState(context.cwd, context.sessionManager.getSessionId(), emmaRoot); }
    catch (error) {
      // Retired records are viewable but must never supply active permission.
      if (error instanceof Error && error.message.startsWith("Unsupported Emma session state:")) return null;
      throw error;
    }
  }

  function target(context: ExtensionContext, task: string) {
    const piId = files.piIdFromTask(task);
    if (piId !== context.sessionManager.getSessionId()) throw new Error("目标任务不属于当前 Pi 会话。");
    const directory = files.assertOwnedDirectory(context.cwd, task);
    const raw = files.readRegular(path.join(directory, "status.json"));
    const state = JSON.parse(raw);
    if (!state || typeof state !== "object" || typeof state.status !== "string" || typeof state.command !== "string") throw new Error("任务状态无效。");
    if (state.status === "released") throw new Error("该任务已退出 Emma 编排，不能从这里续接。");
    const canContinue = supported.has(state.command) && (state.status === state.command || state.status === "stashed");
    if (canContinue) workflow.validateSessionState(state, directory, emmaRoot);
    return { directory, raw, state, piId, canContinue };
  }

  async function run(task: string, context: ExtensionContext) {
    if (busy) { context.ui.notify("恢复选择正在进行中。", "warning"); return; }
    if (context.mode !== "tui" || !context.hasUI) throw new Error("任务恢复选择需要 Pi 交互式终端。");
    if (!context.isProjectTrusted()) throw new Error("任务恢复需要先信任当前项目。");
    if (!context.sessionManager.getSessionFile()) throw new Error("任务恢复需要持久 Pi 会话。");
    busy = true;
    try {
      const initial = target(context, task.trim());
      const manager = context.sessionManager;
      const sessionFile = manager.getSessionFile()!;
      const leaf = manager.getLeafId();
      const entries = structuredClone(manager.getEntries());
      if (leaf !== null && !entries.some((entry) => entry.id === leaf)) throw new Error("恢复分支锚点无效。");
      const projection = leaf === null ? [] : buildSessionProjection(entries, leaf).messages;
      const source = initial.state.status === "stashed"
        ? "优先阅读 handoff；缺失时生成 talk.md（最近200条 / 全文最多6,000字符）。"
        : initial.canContinue ? "继续时生成 talk.md，结合任务目录材料与当前现场续接。" : "只打开或输入新的要求，不自动重新开始任务。";
      const choice: ResumeChoice = await context.ui.custom((tui, theme, _keys, done) => new ResumeView(tui, theme, {
        title: initial.state.intent || task, directory: initial.directory, status: initial.state.status,
        canContinue: initial.canContinue, canOpen: initial.state.status === "stashed" || !initial.canContinue, source,
      }, done));
      if (!choice || choice.action === "cancel" || choice.action === "open") return;
      if (manager.getSessionId() !== initial.piId || manager.getSessionFile() !== sessionFile || manager.getLeafId() !== leaf) throw new Error("会话或分支已变化，请重新打开恢复选择。");
      const current = target(context, task.trim());
      if (current.raw !== initial.raw) throw new Error("任务状态已变化，请重新打开恢复选择。");
      let message: string;
      if (choice.action === "custom") {
        const active = latestBinding(context);
        pending = active?.active && active.sessionDir === current.directory ? null : { directory: current.directory, sessionId: task.trim(), confirmed: false, resumable: current.canContinue };
        message = `任务目录：${current.directory}\n\n我的要求：\n${choice.text}`;
      } else {
        if (!current.canContinue) throw new Error("当前状态不支持自动继续。");
        let material: string | null = null;
        if (current.state.status === "stashed") {
          const handoff = files.handoffFile(context.cwd, current.directory, current.state);
          if (files.readRegular(handoff, true) !== null) material = handoff;
        }
        if (material) message = files.continueMessage(current.directory, material, "handoff");
        else {
          const text = files.buildTalk({ directory: current.directory, piSessionId: current.piId, sessionFile, leafId: leaf, messages: projection });
          material = files.writeTalk(current.directory, text);
          message = files.continueMessage(current.directory, material, "talk");
        }
        const active = workflow.latestSessionState(context.cwd, current.piId, emmaRoot);
        pending = active?.active && active.sessionDir === current.directory ? null : { directory: current.directory, sessionId: task.trim(), confirmed: true, resumable: true };
      }
      pi.sendUserMessage(message);
    } finally { busy = false; }
  }

  pi.registerFlag("emma-resume", { description: "Open the Emma task continuation choice without a model request", type: "string" });
  pi.registerCommand("emma-resume", { description: "Open an Emma task continuation choice", handler: run });
  pi.on("session_start", async (_event, context) => {
    pending = null;
    if (startupConsumed) return;
    startupConsumed = true;
    const task = pi.getFlag("emma-resume");
    if (typeof task !== "string" || !task) return;
    try { await run(task, context); }
    catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      if (context.mode !== "tui" || !context.hasUI) process.stderr.write(`Emma resume: ${message}\n`);
      else context.ui.notify(message, "error");
    }
  });
  pi.on("before_agent_start", (_event, context) => {
    if (!pending) return;
    const active = latestBinding(context);
    if (active?.active && active.sessionDir === pending.directory) { pending = null; return; }
    const instruction = pending.confirmed
      ? `用户已确认继续指定任务原阶段。先读材料，然后调用 continue(action=adopt,session="${pending.sessionId}") 绑定目标。`
      : pending.resumable
        ? "用户输入的是自定义要求，不表示已确认续接。先阅读指定任务材料并处理用户要求；若需恢复或修改任务，按 Emma 规则确认并采用指定目标，不借用其他任务的授权。"
        : "这是已关闭或退役任务，仅阅读材料并处理用户要求；不能采用该任务或借用其他任务授权。新的实施工作须单独获得授权。";
    return { message: { customType: "emma-resume-target", display: true, content: `目标：${pending.directory}，不是其他已绑定任务。${instruction} 绑定成功后所有操作使用返回的新目录和材料路径；绑定前不得修改代码或调用 next/handoff。材料不授予新的施工权限。` } };
  });
  // Keep target protection through retries, compaction and queued continuation.
  // Only full settlement ends a custom response; continue still requires adoption.
  pi.on("agent_settled", () => {
    if (pending && !pending.confirmed) pending = null;
  });
  pi.on("tool_result", (event, context) => {
    if (!pending || event.toolName !== "continue" || event.isError) return;
    const input = event.input as { action?: string; session?: string };
    if (input?.action !== "adopt" || input.session !== pending.sessionId) return;
    for (const block of event.content || []) {
      if (block.type !== "text") continue;
      try {
        const result = JSON.parse(block.text);
        const active = workflow.latestSessionState(context.cwd, context.sessionManager.getSessionId(), emmaRoot);
        if (result.action === "adopted" && result.previousSessionId === pending.sessionId && active?.active && active.sessionId === result.sessionId) pending = null;
      } catch { /* Non-JSON result is not evidence of a completed adoption. */ }
    }
  });
  pi.on("tool_call", (event, context) => {
    if (!pending) return;
    const active = latestBinding(context);
    if (active?.active && active.sessionDir === pending.directory) { pending = null; return; }
    if (["write", "edit", "bash", "powershell", "next", "handoff", "Agent"].includes(event.toolName)) return { block: true, reason: "请先读取指定任务材料并通过 continue adopt 绑定目标，再使用返回的新目录继续。" };
    if (event.toolName === "continue" && (event.input as { action?: string })?.action === "adopt" && (event.input as { session?: string })?.session !== pending.sessionId) return { block: true, reason: "只能采用已选择的目标任务。" };
  });
}
