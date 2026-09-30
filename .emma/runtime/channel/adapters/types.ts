import type { ChildProcessByStdio } from "node:child_process";
import type { Readable, Writable } from "node:stream";

import type { ChannelEventKind } from "../upstream/core/internal/store/events.js";

export interface AdapterEvent {
  kind: ChannelEventKind;
  payload?: Record<string, unknown>;
}

export interface AdapterSideEffect {
  persistSessionId?: string;
  persistThreadId?: string;
  reply?: string[];
}

export interface ParseResult {
  events: AdapterEvent[];
  side?: AdapterSideEffect;
}

export type WorkerChild = ChildProcessByStdio<Writable, Readable, Readable>;

export interface SupervisorView {
  resume?: string;
  model?: string;
  thinking?: string;
  tools: string[];
  systemPrompt: string;
  systemPromptFile: string;
  sessionDir: string;
  workerExtension: string;
  cwd: string;
}

export interface WorkerAdapter<Ctx = unknown> {
  readonly provider: "pi";
  buildArgs(view: SupervisorView): string[];
  createCtx(): Ctx;
  handshake?(args: {
    child: WorkerChild;
    ctx: Ctx;
    view: SupervisorView;
  }): Promise<void>;
  isReady(ctx: Ctx): boolean;
  parseLine(line: string, ctx: Ctx): ParseResult;
  encodeUserMessage(
    text: string,
    ctx: Ctx,
    delivery?: { inputSeq: number },
  ): string;
  encodeSteerMessage(
    text: string,
    ctx: Ctx,
    delivery: { inputSeq: number; active: boolean },
  ): string;
  encodeInterruptMessage(text: string, ctx: Ctx): string;
  waitForAccepted?(ctx: Ctx, timeoutMs?: number): Promise<string>;
}
