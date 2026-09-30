import { randomUUID } from "node:crypto";
import * as path from "node:path";

// pi-goal (npm:@narumitw/pi-goal) managed-run protocol, per its run-protocol.ts:
// start/cancel are shared event-bus channels; run events arrive on a
// per-runId channel. "active" is published synchronously during start
// handling; terminal events arrive after the goal transition settles.
const GOAL_RUN_START_CHANNEL = "pi-goal:start";
const GOAL_RUN_CANCEL_CHANNEL = "pi-goal:cancel";
const RUN_ID_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;
const MAX_OBJECTIVE_CHARS = 4000;

const TERMINAL_NOTICE: Record<string, string> = {
  blocked: "目标受阻：需要用户或外部操作解除后用 /goal resume 继续",
  paused: "目标已暂停（自动轮次上限或手动暂停）：/goal resume 可继续",
  usage_limited: "目标因提供商配额限制停止：配额恢复后 /goal resume 继续",
  budget_limited: "目标 token 预算耗尽：在 pi-goal 提高预算后 /goal resume 继续",
  cleared: "目标已被清除或取代",
};

const RPC_DISABLED_NOTICE =
  "Emma build 自主循环未启动：pi-goal 托管协议未开启。重跑 Emma 安装或工作流更新可开启（emma-doctor 可检查）。";

const GOAL_EXISTS_NOTICE =
  "Emma build 自主循环未启动：已有 pi-goal 目标占用（可能是上一轮暂停的目标）。运行 /goal clear 后重新进入 build 可恢复。";

type EventBus = {
  emit(channel: string, data: unknown): void;
  on?: (channel: string, handler: (data: unknown) => void) => (() => void) | void;
};

type GoalAutonomyDeps = {
  events: EventBus;
  sendUserMessage: (content: string) => void;
  sessionStatus: (projectDir: string, piSessionId: string) => { command: string };
};

type StartBuildGoalInput = {
  piSessionId: string;
  projectDir: string;
  sessionDir: string;
  methodPath: string;
  notify: (message: string, level: "info" | "warning" | "error") => void;
};

type TrackedRun = {
  runId: string;
  piSessionId: string;
  cancelling: boolean;
  dispose: () => void;
};

type GoalRunEvent =
  | { type: "state"; runId: string; goalId?: string; status: string; summary?: string; reason?: string }
  | { type: "error"; runId: string; operation: "start" | "cancel"; error: { code: string; message: string } };

function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : undefined;
}

function parseRunEvent(value: unknown): GoalRunEvent | undefined {
  const raw = record(value);
  if (!raw || typeof raw.runId !== "string") return undefined;
  if (raw.type === "error") {
    const error = record(raw.error);
    if (!error || typeof error.code !== "string" || typeof error.message !== "string") return undefined;
    return { type: "error", runId: raw.runId, operation: "cancel", error: { code: error.code, message: error.message } };
  }
  if (raw.type === "state" && typeof raw.status === "string") {
    return {
      type: "state",
      runId: raw.runId,
      status: raw.status,
      ...(typeof raw.summary === "string" ? { summary: raw.summary } : {}),
      ...(typeof raw.reason === "string" ? { reason: raw.reason } : {}),
    };
  }
  return undefined;
}

export function buildObjective(projectDir: string, sessionDir: string, methodPath: string): string {
  // Project-relative when inside the project (production layout), absolute
  // otherwise (source-repo layout) — same rule as helper.displayPath.
  const display = (absolute: string) => {
    const relative = path.relative(projectDir, absolute).replace(/\\/g, "/");
    return relative && !relative.startsWith("../") && !path.isAbsolute(relative)
      ? relative
      : path.resolve(absolute).replace(/\\/g, "/");
  };
  return [
    `执行 Emma 施工阶段（build）流程，方法文件：${display(methodPath)}。`,
    "",
    "任务工件：",
    `- 已批准实施计划：${display(sessionDir)}/implement.md`,
    `- 验收标准：${display(sessionDir)}/prd.md`,
    "",
    "完成定义（build METHOD 第 6 步，全部满足才算完成）：",
    "- 改动完成、必要验证通过、评审范围完整且无未关闭问题；",
    "- 评审用 emma_review 工具（task=true）执行；用户明确跳过评审时记录该决定，仍须完成已确认的改动与必要验证；",
    "- 问题关闭须有修复与验证结果，或经复评确认不成立。",
    "",
    "收尾顺序：满足完成定义后，先以完成证据总结调用 goal_complete，再立即按 METHOD「汇报与交接」用 gate 收尾。",
    "若计划失效需转 plan、原因未明需转 hunt、或会话收工：先调用 goal_complete（summary 如实说明转出原因与本轮实际交付）再执行阶段转换，以释放唯一目标槽。",
    "",
    "约束：需要用户决定或取舍时用 ask 或 gate 工具等待用户，不要用纯文本提问后停止。",
  ].join("\n");
}

export function createGoalAutonomy(deps: GoalAutonomyDeps): {
  startBuildGoal(input: StartBuildGoalInput): void;
  cancelBuildGoal(piSessionId: string, reason: string): void;
  handleSettled(piSessionId: string, projectDir: string): void;
  dispose(): void;
} {
  const runs = new Map<string, TrackedRun>(); // piSessionId -> tracked managed run
  const pendingHandoff = new Set<string>(); // piSessionIds awaiting the settled-boundary handoff
  const startBlockedNotified = new Set<string>(); // piSessions already told why a start was rejected

  const forget = (run: TrackedRun) => {
    if (runs.get(run.piSessionId) === run) runs.delete(run.piSessionId);
    run.dispose();
  };

  const handleRunEvent = (run: TrackedRun, notify: StartBuildGoalInput["notify"]) => (value: unknown) => {
    const event = parseRunEvent(value);
    if (!event || event.runId !== run.runId) return;
    if (event.type === "error") {
      // RUN_NOT_FOUND on cancel (e.g. a waiting goal): nothing to do.
      if (event.error.code === "RUN_NOT_FOUND") {
        forget(run);
        return;
      }
      if (event.error.code === "GOAL_ALREADY_EXISTS" || event.error.code === "RPC_DISABLED") {
        // A rejected start must never leave a tracked run behind; the notice
        // itself is once per Pi session.
        if (!startBlockedNotified.has(run.piSessionId)) {
          startBlockedNotified.add(run.piSessionId);
          notify(
            event.error.code === "GOAL_ALREADY_EXISTS" ? GOAL_EXISTS_NOTICE : RPC_DISABLED_NOTICE,
            "warning",
          );
        }
      } else {
        notify(`Emma build 自主循环未启动：pi-goal 返回 ${event.error.code}（${event.error.message}）`, "warning");
      }
      forget(run);
      return;
    }
    if (event.status === "active") {
      if (runs.get(run.piSessionId) !== run) forget(run); // a newer run replaced this one
      return; // stay tracked; continuations are pi-goal's job now
    }
    if (event.status === "complete") {
      forget(run);
      pendingHandoff.add(run.piSessionId);
      return;
    }
    const notice = TERMINAL_NOTICE[event.status];
    if (notice && !run.cancelling) notify(`Emma build 自主循环停止：${notice}`, "warning");
    forget(run);
  };

  return {
    startBuildGoal(input) {
      // One managed goal per Pi session; an already-tracked run is still driving.
      if (runs.has(input.piSessionId)) return;
      // Without bus subscription Emma cannot observe or cancel the run — degrade.
      if (typeof deps.events.on !== "function") return;
      const objective = buildObjective(input.projectDir, input.sessionDir, input.methodPath);
      if (!objective.trim() || objective.length > MAX_OBJECTIVE_CHARS) return; // degrade silently
      const runId = randomUUID();
      if (!RUN_ID_PATTERN.test(runId)) return;
      const unsubscribers: Array<() => void> = [];
      const run: TrackedRun = {
        runId,
        piSessionId: input.piSessionId,
        cancelling: false,
        dispose: () => {
          for (const unsubscribe of unsubscribers) unsubscribe();
        },
      };
      const channel = `pi-goal:event:${runId}`;
      const unsubscribe = deps.events.on(channel, handleRunEvent(run, input.notify));
      if (typeof unsubscribe === "function") unsubscribers.push(unsubscribe);
      // pi-goal publishes "active" (or a start error) synchronously while the
      // start emit is being handled, so the run must be registered first.
      runs.set(input.piSessionId, run);
      try {
        deps.events.emit(GOAL_RUN_START_CHANNEL, { runId, objective });
      } catch {
        forget(run);
      }
    },
    cancelBuildGoal(piSessionId, reason) {
      const run = runs.get(piSessionId);
      if (!run) return;
      // The paused state event (or a RUN_NOT_FOUND error) may still arrive on
      // buses without unsubscribe support; cancelling keeps it silent.
      run.cancelling = true;
      try {
        deps.events.emit(GOAL_RUN_CANCEL_CHANNEL, { runId: run.runId, reason });
      } catch {
        // Cancellation is best-effort; a stale goal expires with the session.
      }
      forget(run);
    },
    handleSettled(piSessionId, projectDir) {
      if (!pendingHandoff.delete(piSessionId)) return;
      try {
        if (deps.sessionStatus(projectDir, piSessionId).command === "build") {
          deps.sendUserMessage(
            "Emma build 目标已完成（评审已关闭）。按 build METHOD 的「汇报与交接」流程继续：从 report.md 汇总本次实际交付并用 gate 收尾。",
          );
        }
      } catch {
        // The handoff nudge is best-effort; the agent can still finish manually.
      }
    },
    dispose() {
      for (const run of [...runs.values()]) forget(run);
      pendingHandoff.clear();
      startBlockedNotified.clear();
    },
  };
}
